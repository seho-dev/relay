use crate::{valid_model_id, PromptParams};
use anyhow::{anyhow, bail, ensure, Context, Result};
use relay_sdk::{SelectOption, UncertainExecution, MAX_FRAME_BYTES};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::{net::IpAddr, path::Path, process::Stdio, time::Duration};
use tokio::{
    fs,
    io::AsyncReadExt,
    process::Command,
    time::{timeout_at, Instant},
};

const HOST_HEADROOM: Duration = Duration::from_millis(250);
const MAX_PATH_OUTPUT: u64 = 16 * 1024;
const MAX_REGISTRY: u64 = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;

#[derive(Deserialize)]
struct Registry {
    version: String,
    url: String,
    password: String,
}

struct Service {
    origin: Url,
    password: String,
    client: Client,
    deadline: Instant,
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}

#[derive(Deserialize)]
struct CatalogModel {
    id: String,
    #[serde(rename = "providerID")]
    provider_id: String,
    name: String,
    enabled: bool,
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
    #[serde(rename = "type")]
    kind: String,
}

impl Service {
    async fn discover(executable: &Path, budget: Duration) -> Result<Self> {
        let deadline = Instant::now()
            .checked_add(budget.saturating_sub(HOST_HEADROOM))
            .context("invalid OpenCode timeout")?;
        let registry = timeout_at(deadline, load_registry(executable))
            .await
            .context("OpenCode shared service discovery timed out")??;
        let mut version = registry.version.splitn(3, '.');
        ensure!(
            version.next() == Some("2")
                && version
                    .next()
                    .is_some_and(|minor| minor.parse::<u64>().is_ok())
                && version.next().is_some_and(|patch| {
                    patch
                        .split(['-', '+'])
                        .next()
                        .is_some_and(|p| p.parse::<u64>().is_ok())
                }),
            "acp.code and code-models require the OpenCode V2 shared service"
        );
        let origin = loopback_origin(&registry.url)
            .context("invalid OpenCode service origin; expected literal loopback HTTP")?;
        ensure!(
            !registry.password.trim().is_empty(),
            "OpenCode shared service password is missing"
        );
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
            password: registry.password,
            client,
            deadline,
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

    async fn catalog(&self, workspace: &str) -> Result<Vec<CatalogModel>> {
        let request = self
            .request(Method::GET, &["api", "model"])?
            .query(&[("location[directory]", workspace)]);
        let mut models: Vec<CatalogModel> = self.send("model discovery", request, None).await?;
        models.retain(|model| model.enabled);
        Ok(models)
    }

    async fn send<T: DeserializeOwned>(
        &self,
        stage: &str,
        request: RequestBuilder,
        prompt_session: Option<&str>,
    ) -> Result<T> {
        let request = request
            .build()
            .map_err(|_| anyhow!("invalid OpenCode {stage} request"))?;
        ensure!(
            Instant::now() < self.deadline,
            "OpenCode deadline elapsed before {stage}"
        );
        let ambiguous = |message: &str| {
            let message = format!("OpenCode {stage} {message}");
            match prompt_session {
                Some(id) => uncertain(id, &message),
                None => anyhow!("{message}"),
            }
        };
        timeout_at(self.deadline, async {
            let response = self
                .client
                .execute(request)
                .await
                .map_err(|_| ambiguous("transport failed"))?;
            let status = response.status();
            if !status.is_success() {
                if status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT {
                    bail!("OpenCode {stage} rejected (HTTP {})", status.as_u16());
                }
                return Err(ambiguous(&format!("returned HTTP {}", status.as_u16())));
            }
            let data = bounded_body(response).await.map_err(ambiguous)?;
            serde_json::from_slice::<Envelope<T>>(&data)
                .map(|envelope| envelope.data)
                .map_err(|_| ambiguous("returned an invalid response"))
        })
        .await
        .map_err(|_| ambiguous("timed out"))?
    }
}

async fn load_registry(executable: &Path) -> Result<Registry> {
    let mut child = Command::new(executable)
        .args(["debug", "paths", "state"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("start OpenCode state path discovery")?;
    let stdout = child
        .stdout
        .take()
        .context("missing OpenCode state path output")?;
    let mut bytes = Vec::new();
    stdout
        .take(MAX_PATH_OUTPUT + 1)
        .read_to_end(&mut bytes)
        .await
        .context("read OpenCode state path")?;
    ensure!(
        bytes.len() as u64 <= MAX_PATH_OUTPUT,
        "OpenCode state path output too large"
    );
    ensure!(
        child
            .wait()
            .await
            .context("wait for OpenCode state path discovery")?
            .success(),
        "OpenCode state path discovery failed"
    );
    let path = std::str::from_utf8(&bytes).map_err(|_| anyhow!("invalid OpenCode state path"))?;
    let path = path.trim_end_matches(['\r', '\n']);
    ensure!(
        !path.contains(['\r', '\n', '\0']) && Path::new(path).is_absolute(),
        "invalid OpenCode state path"
    );

    let path = Path::new(path).join("service.json");
    let metadata = fs::metadata(&path)
        .await
        .context("OpenCode shared service registry unavailable; start OpenCode V2 first")?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_REGISTRY,
        "invalid OpenCode shared service registry file"
    );
    let file = fs::File::open(&path)
        .await
        .context("open OpenCode shared service registry")?;
    bytes.clear();
    file.take(MAX_REGISTRY + 1)
        .read_to_end(&mut bytes)
        .await
        .context("read OpenCode shared service registry")?;
    ensure!(
        bytes.len() as u64 <= MAX_REGISTRY,
        "OpenCode shared service registry too large"
    );
    serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid OpenCode shared service registry"))
}

fn loopback_origin(raw: &str) -> Option<Url> {
    let authority = raw.strip_prefix("http://")?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    // Check the raw authority: Url normalizes non-literal IPv4 forms and dot segments.
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (ip, rest) = bracketed.split_once(']')?;
        let port = if rest.is_empty() {
            None
        } else {
            Some(rest.strip_prefix(':')?)
        };
        (ip, port)
    } else {
        authority
            .split_once(':')
            .map_or((authority, None), |(ip, port)| (ip, Some(port)))
    };
    if !host.parse::<IpAddr>().ok()?.is_loopback()
        || port.is_some_and(|port| port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Url::parse(raw).ok()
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
    (!provider.trim().is_empty() && !id.trim().is_empty() && !value.chars().any(char::is_control))
        .then_some((provider, id))
}

fn valid_id(id: &str, prefix: &str) -> bool {
    id.len() <= 128
        && id.strip_prefix(prefix).is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
}

fn uncertain(session: &str, message: &str) -> anyhow::Error {
    UncertainExecution(format!(
        "{message}; inspect OpenCode session {session}; do not retry automatically"
    ))
    .into()
}

pub(super) async fn models(
    executable: &Path,
    budget: Duration,
    workspace: &str,
) -> Result<Vec<SelectOption>> {
    let service = Service::discover(executable, budget).await?;
    let options: Vec<_> = service
        .catalog(workspace)
        .await?
        .into_iter()
        .map(|model| {
            let value = format!("{}/{}", model.provider_id, model.id);
            ensure!(
                !model.provider_id.contains('/')
                    && valid_model_id(&value)
                    && split_model(&value).is_some(),
                "invalid OpenCode catalog model ID"
            );
            Ok(SelectOption {
                label: model.name,
                value: json!(value),
            })
        })
        .collect::<Result<_>>()?;
    ensure!(
        serde_json::to_vec(&options)?.len() <= MAX_FRAME_BYTES - 1024,
        "OpenCode model options too large"
    );
    Ok(options)
}

pub(super) async fn dispatch(
    executable: &Path,
    budget: Duration,
    workspace: &str,
    params: PromptParams,
) -> Result<Value> {
    let selected = params
        .model
        .as_deref()
        .map(|model| split_model(model).context("OpenCode model must be providerID/id"))
        .transpose()?;
    let service = Service::discover(executable, budget).await?;
    let mut body = json!({"location":{"directory":workspace},"title":"Relay task (acp.code)"});
    if let Some((provider, id)) = selected {
        ensure!(
            service
                .catalog(workspace)
                .await?
                .iter()
                .any(|model| model.provider_id == provider && model.id == id),
            "selected OpenCode model is not enabled in the workspace catalog"
        );
        body["model"] = json!({"providerID":provider,"id":id});
    }
    let request = service
        .request(Method::POST, &["api", "session"])?
        .json(&body);
    let session: Session = service.send("session creation", request, None).await?;
    ensure!(
        valid_id(&session.id, "ses_"),
        "OpenCode session creation returned an invalid session ID"
    );

    let request = service
        .request(Method::POST, &["api", "session", &session.id, "prompt"])?
        .json(&json!({"text":params.prompt}));
    let receipt: Receipt = service
        .send("prompt submission", request, Some(&session.id))
        .await?;
    if receipt.session_id != session.id || receipt.kind != "user" || !valid_id(&receipt.id, "msg_")
    {
        return Err(uncertain(
            &session.id,
            "OpenCode prompt submission returned an invalid receipt",
        ));
    }
    Ok(json!({
        "tool":"opencode","workspaceDir":workspace,"sessionId":session.id,"messageId":receipt.id,"status":"dispatched"
    }))
}
