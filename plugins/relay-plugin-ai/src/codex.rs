use crate::{cli, PromptParams, PromptReply};
use anyhow::{anyhow, bail, ensure, Context, Result};
use futures_util::{SinkExt, StreamExt};
use relay_sdk::{SelectOption, UncertainExecution, MAX_FRAME_BYTES};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{timeout_at, Instant},
};
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
    WebSocketStream,
};

const MAX_MODEL_PAGES: usize = 16;
const CONNECT_ERROR: &str =
    "Codex App Server unavailable; start `codex app-server --listen unix://` and open `codex --remote unix://`";

struct Client {
    transport: Transport,
    deadline: Instant,
    next_id: u64,
}

enum Transport {
    Unix(Box<WebSocketStream<UnixStream>>),
    Stdio {
        stdin: ChildStdin,
        stdout: BufReader<ChildStdout>,
        _child: Child,
    },
}

#[derive(Deserialize)]
struct RpcMessage {
    id: Option<Value>,
    method: Option<String>,
    params: Option<Value>,
    result: Option<Value>,
    error: Option<RpcError>,
}

#[derive(Deserialize)]
struct RpcError {
    code: i64,
}

enum Reply {
    Result(Value),
    Error(i64),
}

enum Packet {
    Response(u64, Reply),
    Notification(String, Value),
    ServerRequest,
}

struct Submission {
    thread_id: String,
    turn_id: String,
    model: Option<String>,
    provider: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelPage {
    data: Vec<Model>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    model: String,
    display_name: String,
    hidden: bool,
}

impl Client {
    async fn connect(deadline: Instant) -> Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context(CONNECT_ERROR)?;
        ensure!(home.is_absolute(), "{CONNECT_ERROR}");
        let path = home.join(".codex/app-server-control/app-server-control.sock");
        let socket = timeout_at(deadline, async {
            let stream = UnixStream::connect(path)
                .await
                .map_err(|_| anyhow!(CONNECT_ERROR))?;
            let config = WebSocketConfig::default()
                .max_frame_size(Some(MAX_FRAME_BYTES))
                .max_message_size(Some(MAX_FRAME_BYTES))
                .max_write_buffer_size(MAX_FRAME_BYTES + 1024);
            // The URL supplies only the HTTP Upgrade request; I/O stays on the Unix socket.
            client_async_with_config("ws://localhost/", stream, Some(config))
                .await
                .map(|(socket, _)| socket)
                .map_err(|_| anyhow!("Codex App Server WebSocket upgrade failed; verify `codex app-server --listen unix://`"))
        })
        .await
        .map_err(|_| anyhow!("Codex App Server connection timed out; {CONNECT_ERROR}"))??;
        Self::initialize(Transport::Unix(Box::new(socket)), deadline, false).await
    }

    async fn spawn(
        mut command: Command,
        deadline: Instant,
        cwd: &Path,
        experimental: bool,
    ) -> Result<Self> {
        ensure!(
            Instant::now() < deadline,
            "Codex deadline elapsed before launch"
        );
        let mut child = command
            .args(["app-server", "--listen", "stdio://"])
            .current_dir(cwd)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| anyhow!("could not start Codex App Server"))?;
        let transport = Transport::Stdio {
            stdin: child.stdin.take().context("Codex stdin is unavailable")?,
            stdout: BufReader::new(child.stdout.take().context("Codex stdout is unavailable")?),
            _child: child,
        };
        Self::initialize(transport, deadline, experimental).await
    }

    async fn initialize(
        transport: Transport,
        deadline: Instant,
        experimental: bool,
    ) -> Result<Self> {
        let private = transport.is_private();
        let mut client = Self {
            transport,
            deadline,
            next_id: 0,
        };
        let mut params = json!({"clientInfo": {
            "name": "relay", "title": "Relay", "version": env!("CARGO_PKG_VERSION")
        }});
        if experimental {
            params["capabilities"] = json!({"experimentalApi": true});
        }
        let ready = if private {
            r#"{"method":"initialized"}"#
        } else {
            r#"{"method":"initialized","params":{}}"#
        };
        client.request("initialize", params, None, None).await?;
        timeout_at(deadline, client.transport.send(ready.into()))
            .await
            .map_err(|_| anyhow!("Codex App Server initialization timed out"))?
            .map_err(|_| anyhow!("Codex App Server initialization notification failed"))?;
        Ok(client)
    }

    async fn request(
        &mut self,
        method: &str,
        params: Value,
        turn_thread: Option<&str>,
        mut early: Option<&mut Vec<(String, Value)>>,
    ) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let text = json!({"id": id, "method": method, "params": params}).to_string();
        ensure!(
            Instant::now() < self.deadline,
            "Codex deadline elapsed before {method}"
        );
        let private = self.transport.is_private();
        let failure = |reason: &str| {
            let message = format!("Codex {method} {reason}");
            match turn_thread {
                Some(_) if private => uncertain_prompt(&message),
                Some(thread) => uncertain(thread, &message),
                None => anyhow!("{message}"),
            }
        };
        let reply = timeout_at(self.deadline, async {
            self.transport.send(text).await?;
            loop {
                match self.packet().await? {
                    Packet::Response(received, reply) if received == id => return Ok(reply),
                    Packet::Response(_, _) => {
                        return Err("returned an unexpected RPC acknowledgement")
                    }
                    Packet::Notification(name, payload) => {
                        if let (Some(thread), Some(early)) = (turn_thread, early.as_deref_mut()) {
                            if payload["threadId"].as_str() == Some(thread) {
                                early.push((name, payload));
                            }
                        }
                    }
                    // Approval and other server requests are for the native client, not Relay.
                    Packet::ServerRequest => {}
                }
            }
        })
        .await
        .map_err(|_| failure("timed out"))?
        .map_err(failure)?;
        match reply {
            Reply::Result(result) => Ok(result),
            Reply::Error(code @ (-32700 | -32602..=-32600 | -32001)) => {
                bail!("Codex {method} rejected (RPC code {code})")
            }
            Reply::Error(_) => Err(failure("returned an unexpected RPC error")),
        }
    }

    async fn packet(&mut self) -> Result<Packet, &'static str> {
        let message: RpcMessage = self.transport.recv(self.deadline).await?;
        if let Some(method) = message.method {
            return Ok(if message.id.is_some() {
                Packet::ServerRequest
            } else {
                Packet::Notification(method, message.params.unwrap_or(Value::Null))
            });
        }
        let id = message
            .id
            .and_then(|value| value.as_u64())
            .ok_or("returned an unexpected RPC acknowledgement")?;
        let reply = match (message.result, message.error) {
            (Some(result), None) => Reply::Result(result),
            (None, Some(error)) => Reply::Error(error.code),
            _ => return Err("returned an invalid RPC acknowledgement"),
        };
        Ok(Packet::Response(id, reply))
    }

    async fn submit(
        &mut self,
        workspace: &str,
        params: &PromptParams,
        early: Option<&mut Vec<(String, Value)>>,
    ) -> Result<Submission> {
        let restricted = self.transport.is_private();
        let mut request = if restricted {
            json!({
                "isolatedDynamicTools": true,
                "ephemeral": true,
                "environments": [],
                "dynamicTools": [],
                "baseInstructions": "You are a helpful assistant.",
                "developerInstructions": "",
                "sandbox": "read-only",
                "approvalPolicy": "never",
            })
        } else {
            json!({})
        };
        request["cwd"] = json!(workspace);
        if let Some(model) = params.model.as_deref() {
            request["model"] = json!(model);
        }
        let thread = self.request("thread/start", request, None, None).await?;
        let thread_id = nonempty_str(&thread["thread"]["id"])
            .context("Codex thread/start returned an invalid thread ID")?;
        let turn = self
            .request(
                "turn/start",
                json!({
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": params.prompt, "text_elements": []}],
                }),
                Some(thread_id),
                early,
            )
            .await?;
        let turn_id = nonempty_str(&turn["turn"]["id"]).ok_or_else(|| {
            let reason = "Codex turn/start returned an invalid initial turn";
            if restricted {
                uncertain_prompt(reason)
            } else {
                uncertain(thread_id, reason)
            }
        })?;
        Ok(Submission {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            model: nonempty_str(&thread["model"]).map(str::to_owned),
            provider: nonempty_str(&thread["modelProvider"]).map(str::to_owned),
        })
    }

    async fn catalog(&mut self) -> Result<Vec<SelectOption>> {
        let mut cursor: Option<String> = None;
        let mut options = Vec::new();
        for _ in 0..MAX_MODEL_PAGES {
            let mut params = json!({"includeHidden": false, "limit": 20});
            if let Some(cursor) = &cursor {
                params["cursor"] = json!(cursor);
            }
            let response = self.request("model/list", params, None, None).await?;
            let page: ModelPage = serde_json::from_value(response)
                .map_err(|_| anyhow!("invalid Codex model catalog"))?;
            for model in page.data.into_iter().filter(|model| !model.hidden) {
                options.push(SelectOption {
                    label: model.display_name,
                    value: json!(model.model),
                });
            }
            let Some(next) = page.next_cursor else {
                return Ok(options);
            };
            ensure!(
                !next.is_empty() && cursor.as_ref() != Some(&next),
                "invalid Codex model catalog cursor"
            );
            cursor = Some(next);
        }
        bail!("Codex model catalog exceeded page limit")
    }
}

impl Transport {
    fn is_private(&self) -> bool {
        matches!(self, Self::Stdio { .. })
    }

    async fn send(&mut self, mut text: String) -> Result<(), &'static str> {
        match self {
            Self::Unix(socket) => socket
                .send(Message::Text(text.into()))
                .await
                .map_err(|_| "send failed"),
            Self::Stdio { stdin, .. } => {
                text.push('\n');
                stdin
                    .write_all(text.as_bytes())
                    .await
                    .map_err(|_| "send failed")
            }
        }
    }

    async fn recv(&mut self, deadline: Instant) -> Result<RpcMessage, &'static str> {
        loop {
            if Instant::now() >= deadline {
                return Err("timed out");
            }
            let parsed = match self {
                Self::Unix(socket) => match socket.next().await {
                    Some(Ok(Message::Text(text))) => serde_json::from_str(&text),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Binary(_) | Message::Frame(_))) => {
                        return Err("returned a non-text frame");
                    }
                    _ => return Err("connection closed or read failed"),
                },
                Self::Stdio { stdout, .. } => {
                    let mut frame = Vec::new();
                    let len = stdout
                        .take(MAX_FRAME_BYTES as u64)
                        .read_until(b'\n', &mut frame)
                        .await
                        .map_err(|_| "connection closed or read failed")?;
                    if frame.last() != Some(&b'\n') {
                        return Err(if len == MAX_FRAME_BYTES {
                            "returned an oversized frame"
                        } else {
                            "connection closed or returned an incomplete frame"
                        });
                    }
                    serde_json::from_slice(&frame)
                }
            };
            return parsed.map_err(|_| "returned invalid JSON");
        }
    }
}

fn nonempty_str(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| !id.is_empty())
}

fn temp_dir() -> Result<tempfile::TempDir> {
    tempfile::tempdir().map_err(|_| anyhow!("could not create Codex working directory"))
}

pub(super) async fn models(command: Command, budget: Duration) -> Result<Vec<SelectOption>> {
    let deadline = cli::deadline(budget, "Codex App Server")?;
    let temp = temp_dir()?;
    Client::spawn(command, deadline, temp.path(), false)
        .await?
        .catalog()
        .await
}

pub(super) async fn prompt(
    command: Command,
    budget: Duration,
    workspace: Option<&str>,
    params: PromptParams,
) -> Result<PromptReply> {
    let deadline = cli::deadline(budget, "Codex App Server")?;
    let temp = temp_dir()?;
    let cwd = temp
        .path()
        .canonicalize()
        .map_err(|_| anyhow!("could not resolve Codex working directory"))?;
    let workspace = workspace
        .or_else(|| cwd.to_str())
        .context("Codex working directory must be UTF-8")?;
    let mut client = Client::spawn(command, deadline, &cwd, true).await?;
    // Notifications can reach stdio before the turn acknowledgement supplies its ID.
    let mut early = Vec::new();
    let submission = client.submit(workspace, &params, Some(&mut early)).await?;
    timeout_at(deadline, prompt_reply(&mut client, submission, early))
        .await
        .map_err(|_| uncertain_prompt("Codex turn/completed timed out"))?
}

pub(super) async fn dispatch(
    budget: Duration,
    workspace: &str,
    params: PromptParams,
) -> Result<Value> {
    let deadline = cli::deadline(budget, "Codex App Server")?;
    let mut client = Client::connect(deadline).await?;
    let Submission {
        thread_id, turn_id, ..
    } = client.submit(workspace, &params, None).await?;
    Ok(json!({
        "tool": "codex",
        "workspaceDir": workspace,
        "sessionId": thread_id,
        "turnId": turn_id,
        "status": "dispatched",
    }))
}

async fn prompt_reply(
    client: &mut Client,
    submission: Submission,
    early: Vec<(String, Value)>,
) -> Result<PromptReply> {
    let Submission {
        thread_id,
        turn_id,
        mut model,
        provider,
    } = submission;
    let transport_error = |reason| uncertain_prompt(&format!("Codex {reason}"));
    let mut early = early.into_iter();
    let mut fallback = String::new();
    let mut final_answer: Option<String> = None;
    loop {
        let (method, params) = match early.next() {
            Some(event) => event,
            None => match client.packet().await.map_err(transport_error)? {
                Packet::Notification(method, params) => (method, params),
                Packet::ServerRequest => continue,
                Packet::Response(_, _) => {
                    return Err(transport_error(
                        "returned an unexpected RPC acknowledgement",
                    ));
                }
            },
        };
        if params["threadId"].as_str() != Some(thread_id.as_str()) {
            continue;
        }
        let event_turn = if method == "turn/completed" {
            params["turn"]["id"].as_str()
        } else {
            params["turnId"].as_str()
        };
        if event_turn != Some(turn_id.as_str()) {
            continue;
        }
        match method.as_str() {
            "item/completed" if params["item"]["type"] == "agentMessage" => {
                let item = &params["item"];
                let Some(piece) = item["text"].as_str() else {
                    continue;
                };
                match item["phase"].as_str() {
                    Some("final_answer") => {
                        final_answer.get_or_insert_with(String::new).push_str(piece);
                    }
                    Some("commentary" | "partial_answer") => {}
                    _ => fallback.push_str(piece),
                }
            }
            "model/rerouted" => {
                if let Some(rerouted) = nonempty_str(&params["toModel"]) {
                    model = Some(rerouted.to_owned());
                }
            }
            "turn/completed" => {
                let turn = &params["turn"];
                match turn["status"].as_str() {
                    Some("completed") if turn.get("error").is_none_or(Value::is_null) => {
                        return Ok(PromptReply {
                            text: final_answer.unwrap_or(fallback),
                            model,
                            provider,
                            stop_reason: None,
                        });
                    }
                    Some("failed" | "interrupted") => bail!("Codex did not complete the prompt"),
                    _ => return Err(transport_error("returned an invalid turn completion")),
                }
            }
            _ => {}
        }
    }
}

fn uncertain(thread: &str, reason: &str) -> anyhow::Error {
    UncertainExecution(format!(
        "{reason}; inspect Codex session {thread}; do not retry automatically"
    ))
    .into()
}

fn uncertain_prompt(reason: &str) -> anyhow::Error {
    UncertainExecution(format!("{reason}; do not retry automatically")).into()
}
