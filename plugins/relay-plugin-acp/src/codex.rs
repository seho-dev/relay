use crate::{valid_model_id, PromptParams};
use anyhow::{anyhow, bail, ensure, Context, Result};
use futures_util::{SinkExt, StreamExt};
use relay_sdk::{SelectOption, UncertainExecution, MAX_FRAME_BYTES};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tokio::{
    net::UnixStream,
    time::{timeout_at, Instant},
};
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
    WebSocketStream,
};

const HOST_HEADROOM: Duration = Duration::from_millis(250);
const MAX_MODEL_PAGES: usize = 16;
const CONNECT_ERROR: &str =
    "Codex App Server unavailable; start `codex app-server --listen unix://` and open `codex --remote unix://`";

struct Client {
    socket: WebSocketStream<UnixStream>,
    deadline: Instant,
    next_id: u64,
}

enum Reply {
    Result(Value),
    Error(i64),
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
    async fn connect(budget: Duration) -> Result<Self> {
        let deadline = Instant::now()
            .checked_add(budget.saturating_sub(HOST_HEADROOM))
            .context("invalid Codex App Server timeout")?;
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context(CONNECT_ERROR)?;
        ensure!(home.is_absolute(), "{CONNECT_ERROR}");
        let path = home.join(".codex/app-server-control/app-server-control.sock");
        let socket = timeout_at(deadline, async {
            let stream = UnixStream::connect(path)
                .await
                .map_err(|_| anyhow!(CONNECT_ERROR))?;
            let peer = stream
                .peer_cred()
                .map_err(|_| anyhow!("cannot verify Codex App Server peer UID"))?;
            // SAFETY: geteuid has no arguments and reads only this process's effective UID.
            ensure!(
                peer.uid() == unsafe { libc::geteuid() },
                "unexpected Codex App Server peer UID"
            );
            let config = WebSocketConfig::default()
                .max_frame_size(Some(MAX_FRAME_BYTES))
                .max_message_size(Some(MAX_FRAME_BYTES))
                .max_write_buffer_size(MAX_FRAME_BYTES + 1024);
            // The URL supplies only the HTTP Upgrade request; I/O stays on the verified Unix socket.
            client_async_with_config("ws://localhost/", stream, Some(config))
                .await
                .map(|(socket, _)| socket)
                .map_err(|_| anyhow!("Codex App Server WebSocket upgrade failed; verify `codex app-server --listen unix://`"))
        })
        .await
        .map_err(|_| anyhow!("Codex App Server connection timed out; {CONNECT_ERROR}"))??;
        let mut client = Self {
            socket,
            deadline,
            next_id: 0,
        };
        client
            .request(
                "initialize",
                json!({"clientInfo": {
                    "name":"relay", "title":"Relay", "version":env!("CARGO_PKG_VERSION")
                }}),
                None,
            )
            .await?;
        let ready = Message::Text(r#"{"method":"initialized","params":{}}"#.into());
        timeout_at(deadline, client.socket.send(ready))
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
    ) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let text = json!({"id":id,"method":method,"params":params}).to_string();
        ensure!(
            text.len() <= MAX_FRAME_BYTES,
            "Codex {method} request too large"
        );
        ensure!(
            Instant::now() < self.deadline,
            "Codex deadline elapsed before {method}"
        );
        let failure = |reason: &str| {
            let message = format!("Codex {method} {reason}");
            match turn_thread {
                Some(thread) => uncertain(thread, &message),
                None => anyhow!("{message}"),
            }
        };
        let reply = timeout_at(self.deadline, async {
            self.socket
                .send(Message::Text(text.into()))
                .await
                .map_err(|_| "send failed")?;
            self.reply(id).await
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

    async fn reply(&mut self, id: u64) -> Result<Reply, &'static str> {
        loop {
            if Instant::now() >= self.deadline {
                return Err("timed out");
            }
            let text = match self.socket.next().await {
                Some(Ok(Message::Text(text))) => text,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(Message::Binary(_) | Message::Frame(_))) => {
                    return Err("returned a non-text frame")
                }
                _ => return Err("connection closed or read failed"),
            };
            let packet: Value = serde_json::from_str(&text).map_err(|_| "returned invalid JSON")?;
            let packet = packet
                .as_object()
                .ok_or("returned an invalid RPC message")?;
            if packet
                .get("jsonrpc")
                .is_some_and(|v| v.as_str() != Some("2.0"))
            {
                return Err("returned an invalid RPC version");
            }
            let rpc_id = packet.get("id");
            let (result, error) = (packet.get("result"), packet.get("error"));
            if let Some(method) = packet.get("method") {
                if method.as_str().is_some_and(|s| !s.is_empty())
                    && rpc_id.is_none_or(|v| v.is_string() || v.as_i64().is_some())
                    && packet
                        .get("params")
                        .is_none_or(|v| v.is_null() || v.is_object() || v.is_array())
                    && result.is_none()
                    && error.is_none()
                {
                    // Approval and other server requests are for the native client, not Relay.
                    continue;
                }
                return Err("returned an invalid RPC message");
            }
            if rpc_id.and_then(Value::as_u64) != Some(id) || packet.contains_key("params") {
                return Err("returned an unexpected RPC acknowledgement");
            }
            return match (result, error) {
                (Some(result), None) if result.is_object() => Ok(Reply::Result(result.clone())),
                (None, Some(error)) if error["message"].is_string() => error["code"]
                    .as_i64()
                    .map(Reply::Error)
                    .ok_or("returned an invalid RPC error"),
                _ => Err("returned an invalid RPC acknowledgement"),
            };
        }
    }

    async fn catalog(&mut self) -> Result<Vec<SelectOption>> {
        let mut cursor: Option<String> = None;
        let mut options = Vec::new();
        let mut size = 0;
        for _ in 0..MAX_MODEL_PAGES {
            let mut params = json!({"includeHidden":false,"limit":20});
            if let Some(cursor) = &cursor {
                params["cursor"] = json!(cursor);
            }
            let response = self.request("model/list", params, None).await?;
            let page: ModelPage = serde_json::from_value(response)
                .map_err(|_| anyhow!("invalid Codex model catalog"))?;
            for model in page.data.into_iter().filter(|model| !model.hidden) {
                ensure!(
                    valid_model_id(&model.model),
                    "invalid Codex catalog model ID"
                );
                let option = SelectOption {
                    label: model.display_name,
                    value: json!(model.model),
                };
                size += serde_json::to_vec(&option)?.len() + 1;
                ensure!(
                    size <= MAX_FRAME_BYTES - 1024,
                    "Codex model options too large"
                );
                options.push(option);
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

pub(super) async fn models(budget: Duration) -> Result<Vec<SelectOption>> {
    Client::connect(budget).await?.catalog().await
}

pub(super) async fn dispatch(
    budget: Duration,
    workspace: &str,
    params: PromptParams,
) -> Result<Value> {
    let mut client = Client::connect(budget).await?;
    let mut request = json!({"cwd":workspace});
    if let Some(model) = params.model {
        ensure!(
            client
                .catalog()
                .await?
                .iter()
                .any(|option| option.value.as_str() == Some(&model)),
            "selected Codex model is not in the catalog"
        );
        request["model"] = json!(model);
    }
    let thread = client.request("thread/start", request, None).await?;
    let thread_id = safe_id(&thread["thread"]["id"])
        .context("Codex thread/start returned an invalid thread ID")?;
    let turn = client
        .request(
            "turn/start",
            json!({
                "threadId":thread_id,
                "input":[{"type":"text","text":params.prompt,"text_elements":[]}]
            }),
            Some(thread_id),
        )
        .await?;
    let turn_id = safe_id(&turn["turn"]["id"])
        .filter(|_| turn["turn"]["status"] == "inProgress")
        .ok_or_else(|| {
            uncertain(
                thread_id,
                "Codex turn/start returned an invalid initial turn",
            )
        })?;
    Ok(
        json!({"tool":"codex","workspaceDir":workspace,"sessionId":thread_id,"turnId":turn_id,"status":"dispatched"}),
    )
}

fn safe_id(value: &Value) -> Option<&str> {
    let id = value.as_str()?;
    let mut bytes = id.bytes();
    (id.len() <= 128
        && bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then_some(id)
}

fn uncertain(thread: &str, reason: &str) -> anyhow::Error {
    UncertainExecution(format!(
        "{reason}; inspect Codex session {thread}; do not retry automatically"
    ))
    .into()
}
