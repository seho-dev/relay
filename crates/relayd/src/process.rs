use crate::model::{PluginState, PluginStatus};
use crate::proxy::ProxySettings;
use anyhow::{anyhow, ensure, Context, Result};
use relay_sdk::{
    ExecuteContext, ExecuteOutput, ExecuteRequest, ListenerHealth, ListenerHealthNotification,
    Message, PluginManifest, SelectOption, StartRequest, TriggerEvent, DEFAULT_RPC_TIMEOUT_SECONDS,
    PROTOCOL_VERSION, QUEUE_CAPACITY,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch};

fn rpc_timeout(method: &str, timeout_seconds: Option<u64>) -> Duration {
    Duration::from_secs(match method {
        "options" | "execute" => timeout_seconds.unwrap_or(DEFAULT_RPC_TIMEOUT_SECONDS),
        _ => DEFAULT_RPC_TIMEOUT_SECONDS,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginDescriptor {
    pub id: String,
    pub protocol_version: u32,
    pub host_version: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}
impl PluginDescriptor {
    pub fn validate(&self) -> Result<()> {
        validate_plugin_id(&self.id)?;
        ensure!(
            self.protocol_version == PROTOCOL_VERSION,
            "incompatible protocolVersion"
        );
        ensure!(
            semver::VersionReq::parse(&self.host_version)?
                .matches(&semver::Version::parse(env!("CARGO_PKG_VERSION"))?),
            "incompatible hostVersion"
        );
        ensure!(!self.command.is_empty(), "empty command");
        Ok(())
    }
}

pub(crate) fn validate_plugin_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            && id != "."
            && id != "..",
        "invalid plugin id"
    );
    Ok(())
}

#[derive(Debug)]
pub struct UnknownExecution(pub String);
impl std::fmt::Display for UnknownExecution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "execution outcome unknown: {}", self.0)
    }
}
impl std::error::Error for UnknownExecution {}
#[derive(Debug)]
enum CallError {
    Remote(relay_sdk::RpcError),
    Transport(String),
}
impl CallError {
    fn into_error(self, execution: bool) -> anyhow::Error {
        match self {
            Self::Remote(error) if execution && error.code == -32002 => {
                UnknownExecution(error.message).into()
            }
            Self::Remote(error) => anyhow!("RPC {}: {}", error.code, error.message),
            Self::Transport(error) if execution => UnknownExecution(error).into(),
            Self::Transport(error) => anyhow!(error),
        }
    }
}
type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, CallError>>>>>;

#[cfg(test)]
mod call_tests {
    use super::*;
    #[test]
    fn rpc_timeout_defaults_and_overrides() {
        for method in ["options", "execute", "handshake", "start", "stop"] {
            assert_eq!(rpc_timeout(method, None), Duration::from_secs(120));
        }
        for method in ["options", "execute"] {
            assert_eq!(rpc_timeout(method, Some(1)), Duration::from_secs(1));
        }
        for method in ["handshake", "start", "stop"] {
            assert_eq!(rpc_timeout(method, Some(1)), Duration::from_secs(120));
        }
    }
    #[test]
    fn only_remote_errors_are_definitive() {
        assert!(CallError::Remote(relay_sdk::RpcError {
            code: -32002,
            message: "outcome unavailable".into()
        })
        .into_error(true)
        .is::<UnknownExecution>());
        assert!(
            CallError::Transport("RPC attacker-controlled diagnostic".into())
                .into_error(true)
                .is::<UnknownExecution>()
        );
        assert!(!CallError::Remote(relay_sdk::RpcError {
            code: -32000,
            message: "failed".into()
        })
        .into_error(true)
        .is::<UnknownExecution>());
    }
    #[tokio::test]
    async fn oversized_local_request_does_not_reach_queue() {
        let manifest = PluginManifest {
            id: "test".into(),
            protocol_version: PROTOCOL_VERSION,
            host_version: "*".into(),
            r#type: None,
            name: "test".into(),
            config_schema: json!({}),
            triggers: vec![],
            actions: vec![],
            quick_actions: vec![],
        };
        let mut client = PluginClient::offline(manifest, "offline".into());
        let (tx, mut rx) = mpsc::channel(1);
        client.tx = tx;
        let error = client
            .call(
                "execute",
                json!("x".repeat(relay_sdk::MAX_FRAME_BYTES)),
                true,
                None,
            )
            .await
            .unwrap_err();
        assert!(!error.is::<UnknownExecution>());
        assert!(rx.try_recv().is_err());
        assert!(client.pending.lock().unwrap().is_empty());
    }
    #[test]
    fn a_full_execution_log_queue_drops_the_log_instead_of_failing() {
        let (tx, mut rx) = mpsc::channel(1);
        let logs = Logs::default();
        logs.lock().unwrap().insert(
            "exec".into(),
            LogSender {
                tx,
                overflow_reported: false,
            },
        );
        let send = |logs: &Logs, execution: &str, message: &str| {
            forward_log(
                logs,
                json!({"executionId":execution,"message":message}),
                "demo",
            )
        };
        // The first log fills the queue, the next one is dropped instead of
        // failing the plugin.
        send(&logs, "exec", "first").unwrap();
        send(&logs, "exec", "second").unwrap();
        assert!(logs.lock().unwrap()["exec"].overflow_reported);
        assert_eq!(rx.try_recv().unwrap(), "first");
        // The freed slot takes the next log again.
        send(&logs, "exec", "third").unwrap();
        assert_eq!(rx.try_recv().unwrap(), "third");
        // A closed channel is not an error either.
        let (closed, receiver) = mpsc::channel(1);
        drop(receiver);
        logs.lock().unwrap().insert(
            "closed".into(),
            LogSender {
                tx: closed,
                overflow_reported: false,
            },
        );
        send(&logs, "closed", "dropped").unwrap();
    }
    #[test]
    fn child_environment_is_allowlisted() {
        let mut command = tokio::process::Command::new("unused");
        command.env("RELAY_HOST_TOKEN", "must-not-leak");
        runtime_environment(&mut command, None);
        let env: Vec<_> = command.as_std().get_envs().collect();
        assert!(!env.iter().any(|(key, _)| *key == "RELAY_HOST_TOKEN"));
        assert!(env.iter().all(|(key, _)| [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "TMPDIR",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "TZ",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR"
        ]
        .iter()
        .any(|allowed| *key == *allowed)));
    }
    #[test]
    fn selected_child_environment_uses_only_the_relay_proxy() {
        let url = "http://localhost:8080";
        let mut command = tokio::process::Command::new("unused");
        command.env("ALL_PROXY", "http://ignored");
        runtime_environment(&mut command, Some(url));
        let env: HashMap<_, _> = command.as_std().get_envs().collect();
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            assert_eq!(env[std::ffi::OsStr::new(key)].unwrap(), url);
        }
        for key in ["NO_PROXY", "no_proxy"] {
            assert_eq!(
                env[std::ffi::OsStr::new(key)].unwrap(),
                "localhost,127.0.0.1,::1"
            );
        }
        assert!(!env.contains_key(std::ffi::OsStr::new("ALL_PROXY")));
    }
}

fn runtime_environment(command: &mut tokio::process::Command, proxy_url: Option<&str>) {
    command.env_clear();
    for key in [
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TZ",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    if let Some(proxy_url) = proxy_url {
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            command.env(key, proxy_url);
        }
        for key in ["NO_PROXY", "no_proxy"] {
            command.env(key, "localhost,127.0.0.1,::1");
        }
    }
}
struct PendingCall {
    pending: Pending,
    id: u64,
}
impl Drop for PendingCall {
    fn drop(&mut self) {
        self.pending.lock().unwrap().remove(&self.id);
    }
}

struct LogSender {
    tx: mpsc::Sender<String>,
    overflow_reported: bool,
}
type Logs = Mutex<HashMap<String, LogSender>>;

fn forward_log(logs: &Logs, params: Value, plugin_id: &str) -> Result<()> {
    let execution = params["executionId"]
        .as_str()
        .context("missing executionId")?;
    let mut logs = logs.lock().unwrap();
    if let Some(log) = logs.get_mut(execution) {
        let message = params["message"].as_str().context("invalid log")?;
        if matches!(
            log.tx.try_send(message.into()),
            Err(mpsc::error::TrySendError::Full(_))
        ) && !log.overflow_reported
        {
            log.overflow_reported = true;
            drop(logs);
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "plugin {plugin_id}: execution log queue full; dropping logs"
            );
        }
    }
    Ok(())
}

struct ExecutionLogs {
    logs: Arc<Logs>,
    id: String,
}
impl Drop for ExecutionLogs {
    fn drop(&mut self) {
        self.logs.lock().unwrap().remove(&self.id);
    }
}

#[derive(Default)]
struct InstanceRuntime {
    active: bool,
    listener_health: Option<ListenerHealth>,
}

pub struct PluginClient {
    pid: Option<u32>,
    instances: Arc<Mutex<HashMap<String, InstanceRuntime>>>,
    pub manifest: PluginManifest,
    tx: mpsc::Sender<Vec<u8>>,
    pending: Pending,
    logs: Arc<Logs>,
    sequence: AtomicU64,
    status: watch::Receiver<PluginState>,
    shutdown: watch::Sender<bool>,
    invalidate: watch::Sender<Option<String>>,
}
impl Drop for PluginClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}
impl PluginClient {
    fn offline(manifest: PluginManifest, error: String) -> Self {
        let (tx, _) = mpsc::channel(1);
        let (_, status) = watch::channel(PluginState {
            plugin_id: manifest.id.clone(),
            status: PluginStatus::Failed,
            last_error: Some(error),
        });
        let (shutdown, _) = watch::channel(false);
        let (invalidate, _) = watch::channel(None);
        Self {
            pid: None,
            manifest,
            tx,
            pending: Arc::default(),
            logs: Arc::default(),
            instances: Arc::default(),
            sequence: AtomicU64::new(1),
            status,
            shutdown,
            invalidate,
        }
    }
    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
        #[cfg(unix)]
        if let Some(pid) = self.pid.filter(|_| self.status() == PluginStatus::Ready) {
            // SAFETY: The PID came from child.id(); process_group(0) used it as the
            // group ID. kill accepts a negative group ID and the valid SIGKILL signal.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
    }
    pub async fn wait_stopped(&self) {
        let mut status = self.status.clone();
        while status.borrow().status == PluginStatus::Ready {
            if status.changed().await.is_err() {
                break;
            }
        }
    }
    pub fn describe(&self) -> PluginManifest {
        self.manifest.clone()
    }
    pub fn status(&self) -> PluginStatus {
        self.status.borrow().status
    }
    pub fn state(&self) -> PluginState {
        self.status.borrow().clone()
    }
    pub fn listener_health(&self, id: &str) -> Option<ListenerHealth> {
        if self.status() != PluginStatus::Ready {
            return None;
        }
        self.instances
            .lock()
            .unwrap()
            .get(id)
            .filter(|instance| instance.active)
            .and_then(|instance| instance.listener_health)
    }
    async fn launch(
        descriptor: &PluginDescriptor,
        directory: &Path,
        emitter: mpsc::Sender<TriggerEvent>,
        cached: Option<PluginManifest>,
        events: tokio::sync::broadcast::Sender<crate::model::Event>,
        proxy_url: Option<&str>,
    ) -> Result<Self> {
        descriptor.validate()?;
        let command = if Path::new(&descriptor.command).is_absolute() {
            Path::new(&descriptor.command).to_owned()
        } else {
            directory.join(&descriptor.command)
        };
        let mut command = tokio::process::Command::new(command);
        runtime_environment(&mut command, proxy_url);
        command
            .args(&descriptor.args)
            .current_dir(directory)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(not(unix))]
        anyhow::bail!("stdio plugins currently require macOS/Linux process groups");
        let mut child = command.spawn().with_context(|| {
            format!(
                "spawn plugin {} command {} in {}",
                descriptor.id,
                descriptor.command,
                directory.display()
            )
        })?;
        let pid = child.id().context("missing child pid")?;
        let mut stdin = child
            .stdin
            .take()
            .expect("plugin stdin was configured as piped");
        let mut stdout = tokio::io::BufReader::new(
            child
                .stdout
                .take()
                .expect("plugin stdout was configured as piped"),
        );
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(QUEUE_CAPACITY);
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let logs = Arc::new(Logs::default());
        let (status_tx, status) = watch::channel(PluginState {
            plugin_id: descriptor.id.clone(),
            status: PluginStatus::Ready,
            last_error: None,
        });
        let (shutdown, mut shutdown_rx) = watch::channel(false);
        let (invalidate, mut invalidate_rx) = watch::channel(None::<String>);
        let pending_task = pending.clone();
        let logs_task = logs.clone();
        let plugin_id = descriptor.id.clone();
        let instances = Arc::new(Mutex::new(HashMap::<String, InstanceRuntime>::new()));
        let instance_notifications = instances.clone();
        tokio::spawn(async move {
            let read = async {
                loop {
                    let message = relay_sdk::read_message(&mut stdout)
                        .await?
                        .context("plugin EOF")?;
                    if let Some(method) = message.method {
                        ensure!(message.id.is_none(), "plugin requests not supported");
                        let params = message.params.unwrap_or(Value::Null);
                        match method.as_str() {
                            "trigger" => {
                                let event: TriggerEvent = serde_json::from_value(params)?;
                                match instance_notifications
                                    .lock()
                                    .unwrap()
                                    .get(&event.instance_id)
                                {
                                    Some(instance) if instance.active => {}
                                    Some(_) => continue,
                                    None => anyhow::bail!("trigger for foreign instance"),
                                }
                                emitter
                                    .try_send(event)
                                    .map_err(|_| anyhow!("trigger queue overflow"))?;
                            }
                            "listener_health" => {
                                let report: ListenerHealthNotification =
                                    serde_json::from_value(params)?;
                                let mut instances = instance_notifications.lock().unwrap();
                                let instance = instances
                                    .get_mut(&report.instance_id)
                                    .context("listener health for foreign instance")?;
                                if !instance.active
                                    || instance.listener_health == Some(report.listener_health)
                                {
                                    continue;
                                }
                                instance.listener_health = Some(report.listener_health);
                                let _ = events.send(crate::model::Event {
                                    run_id: None,
                                    plugin_id: Some(plugin_id.clone()),
                                    instance_id: Some(report.instance_id.clone()),
                                    kind: crate::model::EventKind::ListenerHealth,
                                    data: json!({"listenerHealth": report.listener_health}),
                                });
                            }
                            "log" => forward_log(&logs_task, params, &plugin_id)?,
                            _ => anyhow::bail!("unknown notification"),
                        }
                    } else if let Some(tx) =
                        pending_task.lock().unwrap().remove(&message.id.unwrap())
                    {
                        let _ = tx.send(match message.error {
                            Some(e) => Err(CallError::Remote(e)),
                            None => Ok(message.result.unwrap()),
                        });
                    }
                }
                #[allow(unreachable_code)]
                anyhow::Ok(())
            };
            let write = async {
                use tokio::io::AsyncWriteExt;
                while let Some(frame) = rx.recv().await {
                    stdin.write_all(&frame).await?;
                    stdin.flush().await?;
                }
                anyhow::Ok(())
            };
            let error = tokio::select! { result=read=>format!("{result:?}"),result=write=>format!("{result:?}"),result=child.wait()=>format!("plugin exited: {result:?}"),_=shutdown_rx.changed()=>"plugin shutdown".into(),_=invalidate_rx.changed()=>invalidate_rx.borrow().clone().unwrap_or_else(||"plugin invalidated".into()) };
            #[cfg(unix)]
            // SAFETY: The PID came from child.id(); process_group(0) used it as the
            // group ID. kill accepts a negative group ID and the valid SIGKILL signal.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            let state = PluginState {
                plugin_id: plugin_id.clone(),
                status: if *shutdown_rx.borrow() {
                    PluginStatus::Stopped
                } else {
                    PluginStatus::Failed
                },
                last_error: if *shutdown_rx.borrow() {
                    None
                } else {
                    Some(error.clone())
                },
            };
            let _ = status_tx.send(state.clone());
            let _ = events.send(crate::model::Event {
                run_id: None,
                plugin_id: Some(plugin_id),
                instance_id: None,
                kind: crate::model::EventKind::Plugin,
                data: json!(state),
            });
            for (_, tx) in pending_task.lock().unwrap().drain() {
                let _ = tx.send(Err(CallError::Transport(error.clone())));
            }
            logs_task.lock().unwrap().clear();
        });
        let placeholder = cached.unwrap_or(PluginManifest {
            id: descriptor.id.clone(),
            protocol_version: descriptor.protocol_version,
            host_version: descriptor.host_version.clone(),
            r#type: None,
            name: descriptor.id.clone(),
            config_schema: json!({}),
            triggers: vec![],
            actions: vec![],
            quick_actions: vec![],
        });
        let mut client = Self {
            pid: Some(pid),
            manifest: placeholder,
            tx,
            pending,
            logs,
            sequence: AtomicU64::new(1),
            status,
            shutdown,
            invalidate,
            instances,
        };
        let handshake = async {
            let value = client
                .call(
                    "handshake",
                    json!({"protocolVersion":PROTOCOL_VERSION,"hostVersion":env!("CARGO_PKG_VERSION")}),
                    false,
                    None,
                )
                .await?;
            let manifest: PluginManifest = serde_json::from_value(value)?;
            ensure!(
                manifest.id == descriptor.id
                    && manifest.protocol_version == descriptor.protocol_version
                    && manifest.host_version == descriptor.host_version,
                "handshake differs from plugin.json"
            );
            Ok(manifest)
        }
        .await;
        let manifest = match handshake {
            Ok(manifest) => manifest,
            Err(error) => {
                client.shutdown();
                client.wait_stopped().await;
                return Err(error);
            }
        };
        client.manifest = manifest;
        Ok(client)
    }
    async fn call(
        &self,
        method: &str,
        params: Value,
        execution: bool,
        timeout_seconds: Option<u64>,
    ) -> Result<Value> {
        let id = self.sequence.fetch_add(1, Ordering::Relaxed);
        let frame = relay_sdk::encode_message(&Message::request(Some(id), method, params))?;
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap();
            ensure!(pending.len() < QUEUE_CAPACITY, "pending request limit");
            pending.insert(id, tx);
        }
        let _cleanup = PendingCall {
            pending: self.pending.clone(),
            id,
        };
        if self.tx.try_send(frame).is_err() {
            self.pending.lock().unwrap().remove(&id);
            anyhow::bail!("plugin unavailable or queue full");
        }
        // Once queued, an action may have reached the child. Never replay it.
        let result = tokio::time::timeout(rpc_timeout(method, timeout_seconds), rx).await;
        if result.is_err() && matches!(method, "start" | "stop") {
            let _ = self.invalidate.send(Some(format!(
                "lifecycle {method} timed out; plugin invalidated"
            )));
            self.wait_stopped().await;
        }
        self.pending.lock().unwrap().remove(&id);
        match result {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(error))) => Err(error.into_error(execution)),
            other => Err(
                CallError::Transport(format!("plugin call {method}: {other:?}"))
                    .into_error(execution),
            ),
        }
    }
    pub async fn start_instance(
        &self,
        id: &str,
        config: Value,
        timeout_seconds: Option<u64>,
    ) -> Result<()> {
        self.instances.lock().unwrap().insert(
            id.into(),
            InstanceRuntime {
                active: true,
                listener_health: None,
            },
        );
        let result = self
            .call(
                "start",
                json!(StartRequest {
                    instance_id: id.into(),
                    config,
                    timeout_seconds,
                }),
                false,
                None,
            )
            .await;
        if result.is_err() {
            self.instances
                .lock()
                .unwrap()
                .insert(id.into(), InstanceRuntime::default());
        }
        result?;
        Ok(())
    }
    pub async fn stop_instance(&self, id: &str) -> Result<()> {
        if let Some(instance) = self.instances.lock().unwrap().get_mut(id) {
            *instance = InstanceRuntime::default();
        }
        let result = self
            .call("stop", json!({"instanceId":id}), false, None)
            .await;
        if result.is_err() {
            let _ = self
                .invalidate
                .send(Some("lifecycle stop failed; plugin invalidated".into()));
            self.wait_stopped().await;
        }
        result?;
        Ok(())
    }
    pub async fn resolve_options(
        &self,
        id: &str,
        source: &str,
        state: Value,
        timeout_seconds: Option<u64>,
    ) -> Result<Vec<SelectOption>> {
        Ok(serde_json::from_value(
            self.call(
                "options",
                json!({"instanceId":id,"source":source,"formState":state}),
                false,
                timeout_seconds,
            )
            .await?,
        )?)
    }
    pub async fn execute(
        &self,
        ctx: ExecuteContext,
        timeout_seconds: Option<u64>,
    ) -> Result<ExecuteOutput> {
        let execution_id = ctx.execution_id;
        self.logs.lock().unwrap().insert(
            execution_id.clone(),
            LogSender {
                tx: ctx.log_tx,
                overflow_reported: false,
            },
        );
        let _cleanup = ExecutionLogs {
            logs: self.logs.clone(),
            id: execution_id.clone(),
        };
        let result = self
            .call(
                "execute",
                json!(ExecuteRequest {
                    execution_id: execution_id.clone(),
                    instance_id: ctx.instance_id,
                    instance_config: ctx.instance_config,
                    action_id: ctx.action_id,
                    params: ctx.params,
                    artifacts: ctx.artifacts
                }),
                true,
                timeout_seconds,
            )
            .await;
        self.logs.lock().unwrap().remove(&execution_id);
        serde_json::from_value(result?)
            .map_err(|error| UnknownExecution(format!("invalid execute response: {error}")).into())
    }
}

pub(crate) struct PluginDirectory {
    pub(crate) path: PathBuf,
    pub(crate) descriptor: Result<(PathBuf, PluginDescriptor)>,
}

pub(crate) fn read_descriptor(directory: &Path) -> Result<PluginDescriptor> {
    let path = directory.join("plugin.json");
    ensure!(
        std::fs::symlink_metadata(&path)?.is_file(),
        "not a regular plugin descriptor"
    );
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

pub(crate) async fn discover(
    directories: Vec<PluginDirectory>,
    cache: &Path,
    emitter: mpsc::Sender<TriggerEvent>,
    events: tokio::sync::broadcast::Sender<crate::model::Event>,
    startup_proxy: &ProxySettings,
) -> Result<(
    HashMap<String, Arc<PluginClient>>,
    HashMap<String, PluginState>,
)> {
    let mut plugins = HashMap::new();
    let mut failures = HashMap::new();
    for entry in std::fs::read_dir(cache)? {
        let entry = entry?;
        if let Ok(bytes) = std::fs::read(entry.path()) {
            if let Ok(manifest) = serde_json::from_slice::<PluginManifest>(&bytes) {
                plugins.insert(
                    manifest.id.clone(),
                    Arc::new(PluginClient::offline(
                        manifest,
                        "plugin descriptor unavailable; using offline manifest".into(),
                    )),
                );
            }
        }
    }
    let mut discovered = HashSet::new();
    for PluginDirectory { path, descriptor } in directories {
        let mut failed_id = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let load = async {
            let (directory, descriptor) = descriptor?;
            failed_id = descriptor.id.clone();
            if !discovered.insert(descriptor.id.to_ascii_lowercase()) {
                eprintln!(
                    "plugin {}: duplicate id {}; first directory wins",
                    directory.display(),
                    descriptor.id
                );
                return Ok(None);
            }
            descriptor.validate()?;
            let cache_file = cache.join(format!("{}.json", descriptor.id));
            let cached = std::fs::read(&cache_file)
                .ok()
                .and_then(|v| serde_json::from_slice::<PluginManifest>(&v).ok())
                .filter(|m| {
                    m.id == descriptor.id
                        && m.protocol_version == descriptor.protocol_version
                        && m.host_version == descriptor.host_version
                });
            let directory = std::fs::canonicalize(&directory)?;
            let client = match PluginClient::launch(
                &descriptor,
                &directory,
                emitter.clone(),
                cached.clone(),
                events.clone(),
                startup_proxy.url_for(&descriptor.id),
            )
            .await
            {
                Ok(client) => {
                    let temporary = cache_file.with_extension("json.tmp");
                    let persist = (|| -> Result<()> {
                        std::fs::write(&temporary, serde_json::to_vec(&client.manifest)?)?;
                        std::fs::rename(temporary, cache_file)?;
                        Ok(())
                    })();
                    if let Err(error) = persist {
                        client.shutdown();
                        client.wait_stopped().await;
                        return Err(error);
                    }
                    client
                }
                Err(error) => {
                    eprintln!("plugin {}: {error:#}", descriptor.id);
                    if let Some(cached) = cached {
                        PluginClient::offline(cached, format!("{error:#}"))
                    } else {
                        return Err(error);
                    }
                }
            };
            anyhow::Ok(Some((descriptor.id, Arc::new(client))))
        }
        .await;
        match load {
            Ok(Some((id, client))) => {
                plugins.insert(id, client);
            }
            Ok(None) => {}
            Err(error) => {
                let error = format!("{}: {error:#}", path.display());
                eprintln!("plugin {error}");
                failures.insert(
                    failed_id.clone(),
                    PluginState {
                        plugin_id: failed_id,
                        status: PluginStatus::Failed,
                        last_error: Some(error),
                    },
                );
            }
        }
    }
    Ok((plugins, failures))
}
