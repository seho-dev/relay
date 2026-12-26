use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const QUEUE_CAPACITY: usize = 128;
pub const DEFAULT_RPC_TIMEOUT_SECONDS: u64 = 120;
pub const MAX_INSTANCE_TIMEOUT_SECONDS: u64 = 300;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub jsonrpc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}
fn present_value<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Value>, D::Error> {
    Ok(Some(Value::deserialize(d)?))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandshakeRequest {
    pub protocol_version: u32,
    pub host_version: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartRequest {
    pub instance_id: String,
    pub config: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StopRequest {
    pub instance_id: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptionsRequest {
    pub instance_id: String,
    pub source: String,
    pub form_state: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogNotification {
    pub execution_id: String,
    pub message: String,
}
impl Message {
    pub fn request(id: Option<u64>, method: &str, params: Value) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            method: Some(method.into()),
            params: Some(params),
            result: None,
            error: None,
        }
    }
}

pub async fn read_message<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> Result<Option<Message>> {
    use tokio::io::AsyncBufReadExt;
    let mut frame = Vec::new();
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            anyhow::ensure!(frame.is_empty(), "truncated frame");
            return Ok(None);
        }
        let length = chunk
            .iter()
            .position(|b| *b == b'\n')
            .map(|n| n + 1)
            .unwrap_or(chunk.len());
        anyhow::ensure!(
            frame.len() + length <= MAX_FRAME_BYTES,
            "frame exceeds limit"
        );
        let complete = chunk[length - 1] == b'\n';
        frame.extend_from_slice(&chunk[..length]);
        reader.consume(length);
        if complete {
            let message: Message = serde_json::from_slice(&frame)?;
            anyhow::ensure!(message.jsonrpc == "2.0", "invalid JSON-RPC version");
            anyhow::ensure!(
                if message.method.is_some() {
                    message.params.is_some() && message.result.is_none() && message.error.is_none()
                } else {
                    message.id.is_some()
                        && (message.result.is_some() != message.error.is_some())
                        && message.params.is_none()
                },
                "invalid envelope"
            );
            return Ok(Some(message));
        }
    }
}
pub async fn write_message<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    message: &Message,
) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let bytes = encode_message(message)?;
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

pub fn encode_message(message: &Message) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    anyhow::ensure!(bytes.len() <= MAX_FRAME_BYTES, "frame exceeds limit");
    Ok(bytes)
}

#[derive(Debug)]
pub struct UncertainExecution(pub String);
impl std::fmt::Display for UncertainExecution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for UncertainExecution {}

fn response_frame(mut message: Message, execution: bool) -> Result<Vec<u8>> {
    match encode_message(&message) {
        Ok(frame) => Ok(frame),
        Err(_) => {
            message.result = None;
            message.error = Some(RpcError {
                code: if execution { -32002 } else { -32000 },
                message: "response exceeds frame limit".into(),
            });
            encode_message(&message)
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteRequest {
    pub execution_id: String,
    pub instance_id: String,
    pub instance_config: Value,
    pub action_id: String,
    pub params: Value,
    pub artifacts: Vec<ContextArtifact>,
}

pub async fn serve<P: PluginHandler + 'static>(plugin: std::sync::Arc<P>) -> Result<()> {
    use serde_json::json;
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(QUEUE_CAPACITY);
    let mut writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        use tokio::io::AsyncWriteExt;
        while let Some(frame) = rx.recv().await {
            stdout.write_all(&frame).await?;
            stdout.flush().await?;
        }
        anyhow::Ok(())
    });
    let (triggers, mut trigger_rx) = mpsc::channel(QUEUE_CAPACITY);
    let listeners = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::<
        String,
        std::sync::Arc<tokio::sync::Mutex<bool>>,
    >::new()));
    let notifications = tx.clone();
    let forward = tokio::spawn(async move {
        while let Some(event) = trigger_rx.recv().await {
            let Ok(frame) = encode_message(&Message::request(None, "trigger", json!(event))) else {
                continue;
            };
            if notifications.send(frame).await.is_err() {
                break;
            }
        }
    });
    let mut stdin = tokio::io::BufReader::new(tokio::io::stdin());
    let mut ready = false;
    let mut tasks = tokio::task::JoinSet::new();
    let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(QUEUE_CAPACITY));
    loop {
        let request = tokio::select! {result=read_message(&mut stdin)=>result?,result=&mut writer=>{result??;return Ok(());}};
        let Some(request) = request else {
            break;
        };
        let Some(id) = request.id else {
            anyhow::bail!("host notifications unsupported");
        };
        let method = request
            .method
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("expected request"))?;
        if method == "handshake" {
            let params = request.params.unwrap();
            let manifest = plugin.describe();
            let valid = serde_json::from_value::<HandshakeRequest>(params)
                .ok()
                .is_some_and(|request| {
                    request.protocol_version == PROTOCOL_VERSION
                        && semver::Version::parse(&request.host_version)
                            .ok()
                            .is_some_and(|v| {
                                semver::VersionReq::parse(&manifest.host_version)
                                    .is_ok_and(|r| r.matches(&v))
                            })
                });
            ready = valid;
            tx.send(response_frame(
                Message {
                    jsonrpc: "2.0".into(),
                    id: Some(id),
                    method: None,
                    params: None,
                    result: valid.then(|| json!(manifest)),
                    error: (!valid).then(|| RpcError {
                        code: -32001,
                        message: "incompatible host".into(),
                    }),
                },
                false,
            )?)
            .await?;
            continue;
        }
        anyhow::ensure!(ready, "handshake required");
        let permit = permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| anyhow::anyhow!("request limit exceeded"))?;
        let plugin = plugin.clone();
        let tx = tx.clone();
        let triggers = triggers.clone();
        let listeners = listeners.clone();
        tasks.spawn(async move {
            let _permit = permit;
            let execution = request.method.as_deref() == Some("execute");
            let params = request.params.unwrap();
            let result: Result<Value> = async {
                match request.method.as_deref().unwrap() {
                    "start" => {
                        let p: StartRequest = serde_json::from_value(params)?;
                        anyhow::ensure!(!p.instance_id.is_empty(), "empty instanceId");
                        anyhow::ensure!(
                            p.timeout_seconds.is_none_or(|seconds| (1
                                ..=MAX_INSTANCE_TIMEOUT_SECONDS)
                                .contains(&seconds)),
                            "timeoutSeconds must be between 1 and {MAX_INSTANCE_TIMEOUT_SECONDS}"
                        );
                        let active = std::sync::Arc::new(tokio::sync::Mutex::new(true));
                        let previous = listeners
                            .lock()
                            .unwrap()
                            .insert(p.instance_id.clone(), active.clone());
                        if let Some(previous) = previous {
                            *previous.lock().await = false;
                        }
                        let emitter = TriggerEmitter {
                            triggers,
                            health: Some(HealthReporter {
                                instance_id: p.instance_id.clone(),
                                active: active.clone(),
                                tx: tx.clone(),
                            }),
                        };
                        let result = plugin
                            .start_instance_with_timeout(
                                &p.instance_id,
                                p.config,
                                p.timeout_seconds,
                                emitter,
                            )
                            .await;
                        if result.is_err() {
                            *active.lock().await = false;
                        }
                        result?;
                        Ok(json!({}))
                    }
                    "stop" => {
                        let p: StopRequest = serde_json::from_value(params)?;
                        let active = listeners.lock().unwrap().remove(&p.instance_id);
                        if let Some(active) = active {
                            // Fence old reports before the stop response enters the same writer.
                            *active.lock().await = false;
                        }
                        plugin.stop_instance(&p.instance_id).await?;
                        Ok(json!({}))
                    }
                    "options" => {
                        let p: OptionsRequest = serde_json::from_value(params)?;
                        Ok(json!(
                            plugin
                                .resolve_options(&p.instance_id, &p.source, p.form_state)
                                .await?
                        ))
                    }
                    "execute" => {
                        let request: ExecuteRequest = serde_json::from_value(params)?;
                        let (log_tx, mut logs) = mpsc::channel(64);
                        let (done, mut finished) = tokio::sync::oneshot::channel();
                        let notify = &tx;
                        let execution_id = request.execution_id.clone();
                        let action = async {
                            let result = plugin
                                .execute(ExecuteContext {
                                    execution_id: request.execution_id,
                                    instance_id: request.instance_id,
                                    instance_config: request.instance_config,
                                    action_id: request.action_id,
                                    params: request.params,
                                    artifacts: request.artifacts,
                                    log_tx,
                                })
                                .await;
                            let _ = done.send(());
                            result
                        };
                        let forward = async move {
                            let mut draining = false;
                            loop {
                                let message = if draining {
                                    // A reserved permit can keep recv pending after close.
                                    logs.try_recv().ok()
                                } else {
                                    tokio::select! {
                                        biased;
                                        _ = &mut finished => {
                                            logs.close();
                                            draining = true;
                                            continue;
                                        }
                                        () = notify.closed() => None,
                                        message = logs.recv() => message,
                                    }
                                };
                                let Some(message) = message else {
                                    break;
                                };
                                let Ok(frame) = encode_message(&Message::request(
                                    None,
                                    "log",
                                    json!({"executionId":execution_id,"message":message}),
                                )) else {
                                    continue;
                                };
                                // Close on completion even if the writer is backpressured.
                                let send = notify.send(frame);
                                tokio::pin!(send);
                                let sent = tokio::select! {
                                    biased;
                                    _ = &mut finished, if !draining => {
                                        logs.close();
                                        draining = true;
                                        send.await
                                    }
                                    sent = &mut send => sent,
                                };
                                if sent.is_err() {
                                    break;
                                }
                            }
                            drop(logs);
                        };
                        let (result, ()) = tokio::join!(biased; action, forward);
                        Ok(json!(result?))
                    }
                    _ => anyhow::bail!("method not found"),
                }
            }
            .await;
            let (result, error) = match result {
                Ok(value) => (Some(value), None),
                Err(error) => (
                    None,
                    Some(RpcError {
                        code: if execution && error.is::<UncertainExecution>() {
                            -32002
                        } else if error.to_string() == "method not found" {
                            -32601
                        } else if error.is::<serde_json::Error>() {
                            -32602
                        } else {
                            -32000
                        },
                        message: error.to_string(),
                    }),
                ),
            };
            if let Ok(frame) = response_frame(
                Message {
                    jsonrpc: "2.0".into(),
                    id: Some(id),
                    method: None,
                    params: None,
                    result,
                    error,
                },
                execution,
            ) {
                let _ = tx.send(frame).await;
            }
        });
        while tasks.try_join_next().is_some() {}
    }
    tasks.abort_all();
    forward.abort();
    writer.abort();
    Ok(())
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    #[test]
    fn optional_instance_timeout_preserves_the_old_start_payload() {
        use serde_json::json;
        let mut payload = json!({"instanceId":"test","config":{}});
        let request: StartRequest = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(request.timeout_seconds, None);
        assert_eq!(serde_json::to_value(request).unwrap(), payload);

        payload["timeoutSeconds"] = json!(120);
        let request: StartRequest = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(request.timeout_seconds, Some(120));
        assert_eq!(serde_json::to_value(request).unwrap(), payload);
    }

    #[test]
    fn outbound_frames_are_bounded_before_queueing() {
        let request = Message::request(
            Some(1),
            "execute",
            serde_json::json!({"payload": "x".repeat(MAX_FRAME_BYTES)}),
        );
        assert!(encode_message(&request).is_err());
        let oversized = Message {
            jsonrpc: "2.0".into(),
            id: Some(1),
            method: None,
            params: None,
            result: request.params,
            error: None,
        };
        let frame = response_frame(oversized, true).unwrap();
        assert!(frame.len() <= MAX_FRAME_BYTES);
        let response: Message = serde_json::from_slice(&frame).unwrap();
        assert!(response.result.is_none());
        assert_eq!(response.error.unwrap().code, -32002);
        let error: anyhow::Error = UncertainExecution("outcome unavailable".into()).into();
        assert!(error.context("execute").is::<UncertainExecution>());
    }

    #[tokio::test]
    async fn listener_health_is_typed_and_generation_scoped() {
        let (triggers, mut trigger_rx) = mpsc::channel(4);
        let standalone = TriggerEmitter::new(triggers.clone());
        standalone
            .report_health("one", ListenerHealth::Healthy)
            .await
            .unwrap();
        standalone
            .emit(TriggerEvent {
                instance_id: "one".into(),
                trigger_id: "tick".into(),
                payload: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert_eq!(trigger_rx.recv().await.unwrap().trigger_id, "tick");

        let (tx, mut rx) = mpsc::channel(4);
        let active = std::sync::Arc::new(tokio::sync::Mutex::new(true));
        let emitter = TriggerEmitter {
            triggers,
            health: Some(HealthReporter {
                instance_id: "one".into(),
                active: active.clone(),
                tx,
            }),
        };
        assert!(emitter
            .report_health("other", ListenerHealth::Failed)
            .await
            .is_err());
        emitter
            .report_health("one", ListenerHealth::Degraded)
            .await
            .unwrap();
        let report: Message = serde_json::from_slice(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(report.method.as_deref(), Some("listener_health"));
        assert_eq!(
            report.params.unwrap(),
            serde_json::json!({"instanceId":"one", "listenerHealth":"degraded"})
        );
        *active.lock().await = false;
        emitter
            .report_health("one", ListenerHealth::Failed)
            .await
            .unwrap();
        assert!(rx.try_recv().is_err());
        assert!(
            serde_json::from_value::<ListenerHealthNotification>(serde_json::json!({
                "instanceId":"one", "listenerHealth":"failed", "message":"secret"
            }))
            .is_err()
        );
    }

    #[test]
    fn plugin_manifest_type_is_optional_ai_only() {
        use serde_json::json;
        let mut payload = json!({
            "id": "acp",
            "protocolVersion": 1,
            "hostVersion": "^0.1",
            "name": "ACP",
            "configSchema": {},
            "triggers": [],
            "actions": [],
            "quickActions": [],
        });
        let parsed: PluginManifest = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(parsed.r#type, None);
        assert_eq!(serde_json::to_value(&parsed).unwrap()["type"], json!(null));

        payload["type"] = json!(null);
        let parsed: PluginManifest = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(parsed.r#type, None);
        assert_eq!(serde_json::to_value(&parsed).unwrap(), payload);

        payload["type"] = json!("ai");
        let parsed: PluginManifest = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(parsed.r#type, Some(PluginType::Ai));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), payload);

        for invalid in [json!("other"), json!({"ai": null})] {
            payload["type"] = invalid;
            assert!(serde_json::from_value::<PluginManifest>(payload.clone()).is_err());
        }
    }

    #[tokio::test]
    async fn bounded_frames_and_envelope() {
        assert!(read_message(&mut tokio::io::BufReader::new(
            &vec![b'x'; MAX_FRAME_BYTES + 1][..]
        ))
        .await
        .is_err());
        assert!(read_message(&mut &b"{\"jsonrpc\":\"1.0\"}\n"[..])
            .await
            .is_err());
        let mut bytes = Vec::new();
        write_message(
            &mut bytes,
            &Message::request(Some(1), "handshake", serde_json::json!({})),
        )
        .await
        .unwrap();
        assert_eq!(
            read_message(&mut bytes.as_slice())
                .await
                .unwrap()
                .unwrap()
                .id,
            Some(1)
        );
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub protocol_version: u32,
    pub host_version: String,
    #[serde(rename = "type", default)]
    pub r#type: Option<PluginType>,
    pub name: String,
    pub config_schema: Value,
    pub triggers: Vec<TriggerDef>,
    pub actions: Vec<ActionDef>,
    pub quick_actions: Vec<QuickActionDef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginType {
    Ai,
}

impl<'de> Deserialize<'de> for PluginType {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        match value.as_str() {
            "ai" => Ok(Self::Ai),
            _ => Err(serde::de::Error::unknown_variant(&value, &["ai"])),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TriggerDef {
    pub id: String,
    pub name: String,
    /// Optional description of fields in the trigger payload, not a validator.
    #[serde(rename = "outputSchema", default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionDef {
    pub id: String,
    pub name: String,
    pub schema: Value,
    /// Optional description of fields in `ExecuteOutput::output`, not a validator.
    #[serde(rename = "outputSchema", default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuickActionDef {
    pub id: String,
    pub name: String,
    pub schema: Value,
    pub requires: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SelectOption {
    pub label: String,
    pub value: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerEvent {
    pub instance_id: String,
    pub trigger_id: String,
    pub payload: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListenerHealth {
    Starting,
    Healthy,
    Degraded,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListenerHealthNotification {
    pub instance_id: String,
    pub listener_health: ListenerHealth,
}

#[derive(Clone)]
struct HealthReporter {
    instance_id: String,
    active: std::sync::Arc<tokio::sync::Mutex<bool>>,
    tx: mpsc::Sender<Vec<u8>>,
}

#[derive(Clone)]
pub struct TriggerEmitter {
    triggers: mpsc::Sender<TriggerEvent>,
    health: Option<HealthReporter>,
}

impl TriggerEmitter {
    pub fn new(tx: mpsc::Sender<TriggerEvent>) -> Self {
        Self {
            triggers: tx,
            health: None,
        }
    }

    pub async fn report_health(&self, instance_id: &str, health: ListenerHealth) -> Result<()> {
        if let Some(reporter) = &self.health {
            anyhow::ensure!(reporter.instance_id == instance_id, "foreign instanceId");
            let active = reporter.active.lock().await;
            if *active {
                reporter
                    .tx
                    .send(encode_message(&Message::request(
                        None,
                        "listener_health",
                        serde_json::to_value(ListenerHealthNotification {
                            instance_id: instance_id.into(),
                            listener_health: health,
                        })?,
                    ))?)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn emit(&self, event: TriggerEvent) -> Result<()> {
        self.triggers.send(event).await?;
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextArtifact {
    #[serde(rename = "type")]
    pub kind: String,
    pub data: Value,
}

pub struct ExecuteContext {
    pub execution_id: String,
    pub instance_id: String,
    pub instance_config: Value,
    pub action_id: String,
    pub params: Value,
    pub artifacts: Vec<ContextArtifact>,
    pub log_tx: mpsc::Sender<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExecuteOutput {
    pub output: Value,
    pub artifacts: Vec<ContextArtifact>,
}

#[async_trait]
pub trait PluginHandler: Send + Sync {
    fn describe(&self) -> PluginManifest;
    async fn start_instance(
        &self,
        instance_id: &str,
        config: Value,
        emitter: TriggerEmitter,
    ) -> Result<()>;
    /// Supplies an instance override for options and execution deadlines, not for startup.
    async fn start_instance_with_timeout(
        &self,
        instance_id: &str,
        config: Value,
        _timeout_seconds: Option<u64>,
        emitter: TriggerEmitter,
    ) -> Result<()> {
        self.start_instance(instance_id, config, emitter).await
    }
    async fn stop_instance(&self, instance_id: &str) -> Result<()>;
    async fn resolve_options(
        &self,
        _instance_id: &str,
        _source: &str,
        _form_state: Value,
    ) -> Result<Vec<SelectOption>> {
        Ok(vec![])
    }
    async fn execute(&self, ctx: ExecuteContext) -> Result<ExecuteOutput>;
}
