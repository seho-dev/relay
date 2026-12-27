use crate::{cli, ActionLog, PromptParams, PromptReply};
use anyhow::{anyhow, bail, ensure, Context, Result};
use relay_sdk::{SelectOption, UncertainExecution};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    net::IpAddr,
    path::Path,
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, ChildStdout, Command},
    time::{timeout_at, Instant},
};

const MAX_PATH_OUTPUT: u64 = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const PROMPT_PERMISSIONS: &str = r#"{
  "permissions":[{"action":"*","resource":"*","effect":"deny"}],
  "policies":[{"action":"tool.use","resource":"*","effect":"deny"},
              {"action":"mcp.use","resource":"*","effect":"deny"},
              {"action":"skill.use","resource":"*","effect":"deny"},
              {"action":"plugin.use","resource":"*","effect":"deny"},
              {"action":"websearch.use","resource":"*","effect":"deny"}]
}"#;
const HISTORY_LIMIT: usize = 200;
const PROMPT_SUBMISSION: &str = "prompt submission";

#[derive(Deserialize)]
struct Registry {
    url: String,
    password: String,
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}

#[derive(Deserialize)]
struct Session {
    id: String,
}

#[derive(Deserialize)]
struct Receipt {
    id: String,
    #[serde(rename = "sessionID")]
    session_id: String,
}

struct Service<'a> {
    origin: Url,
    password: String,
    client: Client,
    deadline: Instant,
    private_submission: Option<&'a AtomicBool>,
    log: ActionLog<'a>,
}

impl<'a> Service<'a> {
    async fn discover(command: Command, deadline: Instant, log: ActionLog<'a>) -> Result<Self> {
        let registry = load_registry(command, deadline).await?;
        let origin = loopback_origin(&registry.url)
            .context("invalid OpenCode service origin; expected literal loopback HTTP")?;
        ensure!(
            !registry.password.trim().is_empty(),
            "OpenCode shared service password is missing"
        );
        Self::new(origin, registry.password, deadline, None, log)
    }

    fn new(
        origin: Url,
        credential: String,
        deadline: Instant,
        private_submission: Option<&'a AtomicBool>,
        log: ActionLog<'a>,
    ) -> Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            // Avoid Hyper replaying requests canceled on a reused connection.
            .pool_max_idle_per_host(0)
            .build()
            .map_err(|_| anyhow!("cannot create OpenCode HTTP client"))?;
        Ok(Self {
            origin,
            password: credential,
            client,
            deadline,
            private_submission,
            log,
        })
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .map_err(|_| anyhow!("invalid OpenCode service origin"))?
            .pop_if_empty()
            .extend(path);
        Ok(self
            .client
            .request(method, url)
            .basic_auth("opencode", Some(&self.password)))
    }

    async fn submit(
        &self,
        workspace: &str,
        model: Option<(&str, &str)>,
        text: &str,
    ) -> Result<Receipt> {
        let private = self.private_submission.is_some();
        let title = if private {
            "Relay task (ai.prompt)"
        } else {
            "Relay task (ai.code)"
        };
        let mut body = json!({"location":{"directory":workspace},"title":title});
        if private {
            body["permissions"] = prompt_permissions()["permissions"].clone();
        }
        if let Some((provider, id)) = model {
            body["model"] = json!({"providerID":provider,"id":id});
        }
        let request = self.request(Method::POST, &["api", "session"])?.json(&body);
        let session: Session = self.send("session creation", request, None).await?;
        ensure!(
            !session.id.is_empty(),
            "OpenCode session creation returned an invalid session ID"
        );
        self.log
            .write(format_args!("OpenCode session created session_id={}", session.id));

        let request = self
            .request(Method::POST, &["api", "session", &session.id, "prompt"])?
            .json(&json!({"text":text}));
        let receipt: Receipt = self
            .send(PROMPT_SUBMISSION, request, Some(&session.id))
            .await?;
        if receipt.session_id != session.id || receipt.id.is_empty() {
            return Err(self.problem(
                Some(&session.id),
                "OpenCode prompt submission returned an invalid receipt",
            ));
        }
        self.log.write(format_args!(
            "OpenCode prompt receipt status=queued session_id={}",
            receipt.session_id
        ));
        Ok(receipt)
    }

    async fn complete(&self, receipt: &Receipt) -> Result<PromptReply> {
        let sid = &receipt.session_id;
        // Experimental in OpenCode V2. Idle HTTP status isn't a successful turn outcome.
        self.log.write(format_args!("OpenCode session wait started"));
        let wait = self.request(
            Method::POST,
            &["api", "experimental", "session", sid, "wait"],
        )?;
        let (status, bytes) = self.exchange("session wait", wait, Some(sid)).await?;
        if status != StatusCode::NO_CONTENT || !bytes.is_empty() {
            return Err(self.problem(
                Some(sid),
                "OpenCode returned an invalid session wait response",
            ));
        }
        self.log
            .write(format_args!("OpenCode session wait completed http_status=204"));
        let request = self
            .request(Method::GET, &["api", "session", sid, "message"])?
            .query(&[("limit", HISTORY_LIMIT)])
            .query(&[("order", "asc")]);
        let messages: Vec<Value> = self.send("message history", request, Some(sid)).await?;
        self.log
            .write(format_args!("OpenCode message history fetched"));
        prompt_reply(&messages)
    }

    async fn send<T: DeserializeOwned>(
        &self,
        stage: &'static str,
        request: RequestBuilder,
        prompt_session: Option<&str>,
    ) -> Result<T> {
        let (_, bytes) = self.exchange(stage, request, prompt_session).await?;
        serde_json::from_slice::<Envelope<T>>(&bytes)
            .map(|envelope| envelope.data)
            .map_err(|_| {
                self.problem(
                    prompt_session,
                    &format!("OpenCode {stage} returned an invalid response"),
                )
            })
    }

    fn problem(&self, session: Option<&str>, message: &str) -> anyhow::Error {
        match session {
            Some(_) if self.private_submission.is_some() => {
                UncertainExecution(format!("{message}; do not retry automatically")).into()
            }
            Some(id) => UncertainExecution(format!(
                "{message}; inspect OpenCode session {id}; do not retry automatically"
            ))
            .into(),
            None => anyhow!("{message}"),
        }
    }

    async fn exchange(
        &self,
        stage: &'static str,
        request: RequestBuilder,
        prompt_session: Option<&str>,
    ) -> Result<(StatusCode, Vec<u8>)> {
        let ambiguous =
            |reason: &str| self.problem(prompt_session, &format!("OpenCode {stage} {reason}"));
        let request = request.build().map_err(|_| ambiguous("request was invalid"))?;
        if Instant::now() >= self.deadline {
            return Err(if stage == PROMPT_SUBMISSION {
                anyhow!("OpenCode deadline elapsed before {stage}")
            } else {
                ambiguous("deadline elapsed before request")
            });
        }
        timeout_at(self.deadline, async {
            if stage == PROMPT_SUBMISSION {
                if let Some(submitted) = self.private_submission {
                    submitted.store(true, Ordering::Relaxed);
                }
            }
            let response = self
                .client
                .execute(request)
                .await
                .map_err(|_| ambiguous("transport failed"))?;
            let status = response.status();
            if !status.is_success() {
                if status.is_client_error()
                    && status != StatusCode::REQUEST_TIMEOUT
                    && (prompt_session.is_none() || stage == PROMPT_SUBMISSION)
                {
                    bail!("OpenCode {stage} rejected (HTTP {})", status.as_u16());
                }
                return Err(ambiguous(&format!("returned HTTP {}", status.as_u16())));
            }
            let bytes = bounded_body(response).await.map_err(ambiguous)?;
            Ok((status, bytes))
        })
        .await
        .map_err(|_| {
            if stage == "session wait" {
                self.log.write(format_args!("OpenCode session wait timed out"));
            }
            ambiguous("timed out")
        })?
    }
}

async fn load_registry(mut command: Command, deadline: Instant) -> Result<Registry> {
    command.args(["debug", "paths", "state"]);
    let output = cli::run(command, deadline, "OpenCode state path discovery").await?;
    ensure!(
        output.status.success(),
        "OpenCode state path discovery failed"
    );
    let path = std::str::from_utf8(&output.stdout)
        .map_err(|_| anyhow!("invalid OpenCode state path"))?
        .trim_end_matches(['\r', '\n']);
    ensure!(
        !path.contains(['\r', '\n', '\0']) && Path::new(path).is_absolute(),
        "invalid OpenCode state path"
    );
    let bytes = tokio::fs::read(Path::new(path).join("service.json"))
        .await
        .context("OpenCode shared service registry unavailable; start OpenCode V2 first")?;
    serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid OpenCode shared service registry"))
}

fn loopback_origin(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']);
    if url.scheme() != "http"
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !host.parse::<IpAddr>().ok()?.is_loopback()
    {
        return None;
    }
    Some(url)
}

async fn bounded_body(mut response: Response) -> Result<Vec<u8>, &'static str> {
    if response.content_length().unwrap_or(0) > MAX_BODY as u64 {
        return Err("response too large");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "response read failed")? {
        if chunk.len() > MAX_BODY - bytes.len() {
            return Err("response too large");
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn split_model(value: &str) -> Option<(&str, &str)> {
    let (provider, id) = value.split_once('/')?;
    (!provider.trim().is_empty() && !id.trim().is_empty()).then_some((provider, id))
}

fn configure_standalone(
    command: &mut Command,
    workspace: Option<&str>,
) -> Result<Option<tempfile::TempDir>> {
    let temp = workspace
        .is_none()
        .then(tempfile::tempdir)
        .transpose()
        .context("create isolated OpenCode workspace")?;
    let cwd = workspace
        .map(Path::new)
        .or_else(|| temp.as_ref().map(tempfile::TempDir::path))
        .context("missing OpenCode workspace")?;
    command
        .current_dir(cwd)
        .env("OPENCODE_DB", ":memory:")
        .env("OPENCODE_CONFIG_PROJECT_DISABLE", "1")
        .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
        .env("OPENCODE_DISABLE_CLAUDE_CODE", "1")
        .env("OPENCODE_CONFIG_CONTENT", PROMPT_PERMISSIONS)
        .env_remove("OPENCODE_SIMULATE");
    Ok(temp)
}

pub(super) async fn models(
    mut command: Command,
    budget: Duration,
    workspace: Option<&str>,
) -> Result<Vec<SelectOption>> {
    let deadline = cli::deadline(budget, "OpenCode")?;
    let _temp = configure_standalone(&mut command, workspace)?;
    command.args(["models", "--standalone"]);
    let output = cli::run(command, deadline, "OpenCode model discovery").await?;
    ensure!(output.status.success(), "OpenCode model discovery failed");
    let catalog = std::str::from_utf8(&output.stdout)
        .map_err(|_| anyhow!("invalid OpenCode model catalog"))?;
    let mut seen = HashSet::new();
    let options = catalog
        .lines()
        .map(str::trim)
        .filter(|model| !model.is_empty() && seen.insert(*model))
        .map(|model| SelectOption {
            label: model.into(),
            value: json!(model),
        })
        .collect();
    Ok(options)
}

pub(super) async fn prompt(
    mut command: Command,
    budget: Duration,
    workspace: Option<&str>,
    params: PromptParams,
    log: ActionLog<'_>,
) -> Result<PromptReply> {
    let selected = params
        .model
        .as_deref()
        .map(|model| split_model(model).context("OpenCode model must be providerID/id"))
        .transpose()?;
    let deadline = cli::deadline(budget, "OpenCode")?;
    let _temp = configure_standalone(&mut command, workspace)?;
    let cwd = command
        .as_std()
        .get_current_dir()
        .context("missing OpenCode workspace")?
        .canonicalize()
        .context("resolve OpenCode workspace")?;
    let workspace = cwd.to_str().context("OpenCode workspace must be UTF-8")?;
    let credential = tokio_tungstenite::tungstenite::handshake::client::generate_key();
    ensure!(
        Instant::now() < deadline,
        "OpenCode deadline elapsed before private server launch"
    );
    let mut child = command
        .current_dir(&cwd)
        .args(["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"])
        .env("OPENCODE_PASSWORD", &credential)
        .env("OPENCODE_FILEWATCHER_DISABLE", "1")
        .env_remove("OPENCODE_PTY_HANDOFF")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| anyhow!("could not start OpenCode private server"))?;
    let pid = child.id().context("missing OpenCode private server PID")?;
    // Child::wait closes its owned stdin; keep the native lease separate.
    let lease = child
        .stdin
        .take()
        .context("missing OpenCode private server lease")?;
    let stdout = child
        .stdout
        .take()
        .context("missing OpenCode private server readiness output")?;
    let submitted = AtomicBool::new(false);
    let operation = async {
        let mut stdout = BufReader::new(stdout);
        let origin = private_origin(&mut stdout, deadline).await?;
        let service = Service::new(origin, credential, deadline, Some(&submitted), log)?;
        log.write(format_args!(
            "OpenCode private server readiness confirmed pid={pid}"
        ));
        let receipt = service.submit(workspace, selected, &params.prompt).await?;
        service.complete(&receipt).await
    };
    let result = tokio::select! {
        biased;
        _ = child.wait() => Err(lost_lease(submitted.load(Ordering::Relaxed))),
        result = operation => result,
    };
    drop(lease);
    stop_private_server(&mut child).await;
    result
}

pub(super) async fn dispatch(
    command: Command,
    budget: Duration,
    workspace: &str,
    params: PromptParams,
    log: ActionLog<'_>,
) -> Result<Value> {
    let selected = params
        .model
        .as_deref()
        .map(|model| split_model(model).context("OpenCode model must be providerID/id"))
        .transpose()?;
    let deadline = cli::deadline(budget, "OpenCode")?;
    let service = Service::discover(command, deadline, log).await?;
    let receipt = service.submit(workspace, selected, &params.prompt).await?;
    Ok(json!({
        "tool": "opencode",
        "workspaceDir": workspace,
        "sessionId": receipt.session_id,
        "messageId": receipt.id,
        "status": "dispatched",
    }))
}

async fn private_origin(stdout: &mut BufReader<ChildStdout>, deadline: Instant) -> Result<Url> {
    let mut line = Vec::new();
    timeout_at(
        deadline,
        stdout
            .take(MAX_PATH_OUTPUT + 1)
            .read_until(b'\n', &mut line),
    )
    .await
    .context("OpenCode private server startup timed out")?
    .map_err(|_| anyhow!("could not read OpenCode private server readiness"))?;
    ensure!(
        line.len() as u64 <= MAX_PATH_OUTPUT && line.ends_with(b"\n"),
        "invalid OpenCode private server readiness"
    );
    let ready: Value = serde_json::from_slice(&line)
        .map_err(|_| anyhow!("invalid OpenCode private server readiness"))?;
    ready["url"]
        .as_str()
        .and_then(loopback_origin)
        .filter(|url| {
            url.host_str() == Some("127.0.0.1") && url.port().is_some_and(|port| port != 0)
        })
        .context("invalid OpenCode private server origin")
}

async fn stop_private_server(child: &mut Child) {
    if !matches!(
        tokio::time::timeout(Duration::from_millis(50), child.wait()).await,
        Ok(Ok(_))
    ) {
        let _ = tokio::time::timeout(Duration::from_millis(50), child.kill()).await;
    }
}

fn lost_lease(submitted: bool) -> anyhow::Error {
    if submitted {
        UncertainExecution(
            "OpenCode private server lease lost after prompt submission began; do not retry automatically".into(),
        )
        .into()
    } else {
        anyhow!("OpenCode private server lease lost before prompt submission")
    }
}

fn prompt_permissions() -> Value {
    serde_json::from_str(PROMPT_PERMISSIONS).expect("valid prompt permissions")
}

fn prompt_reply(messages: &[Value]) -> Result<PromptReply> {
    let unknown = || {
        UncertainExecution(
            "OpenCode returned an incomplete or invalid prompt result; do not retry automatically"
                .into(),
        )
    };
    let Some(idle) = messages.last().filter(|row| row["type"] == "idle") else {
        return Err(unknown().into());
    };
    match idle["outcome"].as_str() {
        Some("failed" | "interrupted") => bail!("OpenCode reported a failed prompt"),
        Some("succeeded") if idle.get("error").is_none() => {}
        _ => return Err(unknown().into()),
    }
    let mut text = String::new();
    let mut selected = None;
    for step in messages.iter().filter(|row| row["type"] == "assistant") {
        if let Some(parts) = step["content"].as_array() {
            for part in parts {
                match part["type"].as_str() {
                    Some("text") => {
                        if let Some(piece) = part["text"].as_str() {
                            text.push_str(piece);
                        }
                    }
                    Some("tool") if part["state"]["status"] == "completed" => {
                        bail!("OpenCode reported completed tool use in a restricted prompt");
                    }
                    _ => {}
                }
            }
        }
        match step["finish"].as_str() {
            Some("length") => bail!("OpenCode reply was truncated"),
            Some("content-filter" | "error") => bail!("OpenCode did not complete the reply"),
            _ => {}
        }
        if let (Some(provider), Some(id)) = (
            step["model"]["providerID"].as_str(),
            step["model"]["id"].as_str(),
        ) {
            selected = Some((provider, id));
        }
    }
    Ok(PromptReply {
        text,
        model: selected.map(|(provider, id)| format!("{provider}/{id}")),
        provider: selected.map(|(provider, _)| provider.to_owned()),
        stop_reason: Some("end_turn"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply_history(content: Value, finish: &str) -> [Value; 3] {
        [
            json!({"type":"user","id":"msg_request","text":"prompt"}),
            json!({"type":"assistant","id":"msg_reply","content":content,"finish":finish,
                "model":{"providerID":"provider","id":"model"}}),
            json!({"type":"idle","id":"msg_idle","outcome":"succeeded"}),
        ]
    }

    #[test]
    fn distinguishes_a_complete_reply_from_failure_or_truncation() {
        let mut rows = reply_history(
            json!([{"type":"text","text":"some "},{"type":"reasoning","text":"hmm"},{"type":"text","text":"text"}]),
            "stop",
        );
        let reply = prompt_reply(&rows).unwrap();
        assert_eq!(reply.text, "some text");
        assert_eq!(reply.model.as_deref(), Some("provider/model"));
        assert_eq!(reply.provider.as_deref(), Some("provider"));
        assert_eq!(reply.stop_reason, Some("end_turn"));

        assert!(matches!(
            prompt_reply(&rows[..2]),
            Err(error) if error.is::<UncertainExecution>()
        ));
        rows[1]["finish"] = json!("length");
        assert!(
            matches!(prompt_reply(&rows), Err(error) if error.to_string() == "OpenCode reply was truncated")
        );
        rows[2]["outcome"] = json!("failed");
        assert!(
            matches!(prompt_reply(&rows), Err(error) if error.to_string() == "OpenCode reported a failed prompt")
        );
    }

    #[test]
    fn rejects_completed_tools_and_ignores_unknown_parts() {
        let rows = reply_history(
            json!([
                {"type":"text","text":"answer"},
                {"type":"future_part","data":{}}
            ]),
            "stop",
        );
        assert_eq!(prompt_reply(&rows).unwrap().text, "answer");

        let rows = reply_history(
            json!([
                {"type":"text","text":"answer"},
                {"type":"tool","state":{"status":"completed"}}
            ]),
            "stop",
        );
        assert!(matches!(
            prompt_reply(&rows),
            Err(error) if error.to_string() == "OpenCode reported completed tool use in a restricted prompt"
        ));
    }
}
