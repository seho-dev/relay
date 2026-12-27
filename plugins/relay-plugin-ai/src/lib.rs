mod claude;
mod cli;
mod codex;
mod opencode;

use anyhow::{anyhow, bail, ensure, Context, Result};
use async_trait::async_trait;
use relay_sdk::{
    ActionDef, ExecuteContext, ExecuteOutput, PluginHandler, PluginManifest, PluginType,
    SelectOption, TriggerEmitter, UncertainExecution, DEFAULT_RPC_TIMEOUT_SECONDS, PROTOCOL_VERSION,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{hash_map::Entry, HashMap},
    fmt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tokio::{
    process::Command,
    sync::{mpsc, Semaphore},
    time::Instant,
};

const PROMPT: &str = "ai.prompt";
const CODE: &str = "ai.code";
const MODELS: &str = "models";
const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_MODEL_BYTES: usize = 512;

fn valid_model_id(id: &str) -> bool {
    !id.trim().is_empty()
        && id.len() <= MAX_MODEL_BYTES
        && !id.trim_start().starts_with('-')
        && !id.chars().any(char::is_control)
}

#[derive(Clone, Copy)]
enum Tool {
    Claude,
    Codex,
    OpenCode,
}

impl Tool {
    const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::OpenCode];

    fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
        }
    }

    fn get(id: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|tool| tool.id() == id)
            .context("unsupported AI tool")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstanceConfig {
    tool: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PromptParams {
    model: Option<String>,
    workspace_dir: Option<String>,
    prompt: String,
}

struct PromptReply {
    text: String,
    model: Option<String>,
    provider: Option<String>,
    stop_reason: Option<&'static str>,
}

#[derive(Clone, Copy)]
struct ActionLog<'a> {
    tx: &'a mpsc::Sender<String>,
    action: &'static str,
    tool: Tool,
    started: Instant,
}

impl ActionLog<'_> {
    fn write(self, message: fmt::Arguments<'_>) {
        let _ = self.tx.try_send(format!(
            "{message} action={} tool={} elapsed_ms={}",
            self.action,
            self.tool.id(),
            self.started.elapsed().as_millis()
        ));
    }
}

fn prompt_action(id: &str, name: &str, required: &[&str]) -> ActionDef {
    ActionDef {
        id: id.into(),
        name: name.into(),
        schema: json!({
            "type":"object","additionalProperties":false,
            "properties":{
                "model":{"type":"string","title":"Model","minLength":1,"maxLength":MAX_MODEL_BYTES,
                         "x-widget":"select","x-options-source":MODELS,"x-depends-on":["workspaceDir"],
                         "description":"Model ID to request. Omit to use the tool's default."},
                "workspaceDir":{"type":"string","title":"Workspace directory","minLength":1,
                                 "description":"Absolute path to an existing directory. Required for Claude Code, which must already trust the workspace."},
                "prompt":{"type":"string","title":"Prompt","minLength":1,"maxLength":MAX_PROMPT_BYTES,
                          "description":"Instructions to send to the agent."}
            },"required":required
        }),
        output_schema: Some(if id == CODE {
            json!({"type":"object","properties":{
                "tool":{"type":"string","title":"Tool","description":"Native tool that accepted the coding task."},
                "workspaceDir":{"type":"string","title":"Workspace directory",
                                "description":"Canonical absolute path to the project directory used for the task."},
                "sessionId":{"type":"string","title":"Session ID",
                              "description":"ID of the native session or thread handling the task."},
                "status":{"type":"string","title":"Status",
                           "description":"A status of dispatched means the tool accepted the task, not that it finished."}
            }})
        } else {
            json!({"type":"object","properties":{
                "text":{"type":"string","title":"Reply text","description":"Reply from the native tool."},
                "tool":{"type":"string","title":"Tool","description":"Native tool that returned the reply."},
                "model":{"title":"Model","description":"Reported model ID, or null if unavailable."},
                "provider":{"title":"Provider","description":"Reported provider, or null if unavailable."},
                "stopReason":{"title":"Stop reason","description":"Reported stop reason, or null if unavailable."}
            }})
        }),
    }
}

fn resolve_workspace(raw: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    ensure!(
        !raw.is_empty() && !raw.contains('\0'),
        "workspaceDir must be a nonempty directory path string"
    );
    let path = Path::new(raw);
    ensure!(path.is_absolute(), "workspaceDir must be absolute");
    let path = path
        .canonicalize()
        .context("workspaceDir must resolve to an existing directory")?;
    ensure!(path.is_dir(), "workspaceDir must be an existing directory");
    path.into_os_string()
        .into_string()
        .map(Some)
        .map_err(|_| anyhow!("canonical workspaceDir must be UTF-8"))
}

#[derive(Clone)]
struct Instance {
    tool: Tool,
    path: PathBuf,
    timeout_seconds: Option<u64>,
}

impl Instance {
    fn command(&self) -> Result<Command> {
        let directory = self
            .path
            .parent()
            .context("AI executable path has no parent directory")?;
        let inherited = std::env::var_os("PATH");
        let inherited = inherited
            .iter()
            .flat_map(|path| std::env::split_paths(path))
            .filter(|path| path.is_absolute() && path.as_path() != directory);
        let child_path =
            std::env::join_paths(std::iter::once(directory.to_path_buf()).chain(inherited))
                .context("AI executable directory cannot be used as a single PATH entry")?;
        let mut command = Command::new(&self.path);
        command.env("PATH", child_path);
        Ok(command)
    }

    fn budget(&self) -> Duration {
        Duration::from_secs(self.timeout_seconds.unwrap_or(DEFAULT_RPC_TIMEOUT_SECONDS))
    }
}

pub struct AiPlugin {
    instances: Mutex<HashMap<String, Instance>>,
    agents: Semaphore,
}

impl Default for AiPlugin {
    fn default() -> Self {
        Self {
            instances: Mutex::default(),
            agents: Semaphore::new(4),
        }
    }
}

impl AiPlugin {
    fn require_instance(&self, id: &str) -> Result<Instance> {
        self.instances
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .context("instance not running")
    }
}

#[async_trait]
impl PluginHandler for AiPlugin {
    fn describe(&self) -> PluginManifest {
        PluginManifest {
            id: "ai".into(),
            protocol_version: PROTOCOL_VERSION,
            host_version: "^0.1".into(),
            r#type: Some(PluginType::Ai),
            name: "AI".into(),
            config_schema: json!({
                "type":"object","additionalProperties":false,
                "properties":{
                    "tool":{"type":"string","title":"Tool","enum":Tool::ALL.map(Tool::id),
                            "description":"Local agent tool to use for this instance."},
                    "path":{"type":"string","title":"Executable path","minLength":1,
                            "description":"Absolute path to the tool's native CLI executable."}
                },
                "required":["tool","path"]
            }),
            triggers: vec![],
            actions: vec![
                prompt_action(PROMPT, "Prompt local model", &["prompt"]),
                prompt_action(CODE, "Dispatch coding task", &["prompt", "workspaceDir"]),
            ],
            quick_actions: vec![],
        }
    }

    async fn start_instance(&self, id: &str, config: Value, emitter: TriggerEmitter) -> Result<()> {
        self.start_instance_with_timeout(id, config, None, emitter)
            .await
    }

    async fn start_instance_with_timeout(
        &self,
        id: &str,
        config: Value,
        timeout_seconds: Option<u64>,
        _: TriggerEmitter,
    ) -> Result<()> {
        ensure!(config.is_object(), "AI instance config must be an object");
        let config: InstanceConfig =
            serde_json::from_value(config).context("invalid AI instance config")?;
        let tool = Tool::get(&config.tool)?;
        ensure!(
            !config.path.contains('\0'),
            "AI instance path must not contain NUL"
        );
        let path = PathBuf::from(config.path);
        ensure!(path.is_absolute(), "AI instance path must be absolute");
        let mut instances = self.instances.lock().unwrap();
        let Entry::Vacant(entry) = instances.entry(id.into()) else {
            bail!("instance already running");
        };
        entry.insert(Instance {
            tool,
            path,
            timeout_seconds,
        });
        Ok(())
    }

    async fn stop_instance(&self, id: &str) -> Result<()> {
        self.instances.lock().unwrap().remove(id);
        Ok(())
    }

    async fn resolve_options(
        &self,
        id: &str,
        source: &str,
        form_state: Value,
    ) -> Result<Vec<SelectOption>> {
        let instance = self.require_instance(id)?;
        ensure!(form_state.is_object(), "AI formState must be an object");
        let raw_workspace = match form_state.get("workspaceDir") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_str()
                    .context("workspaceDir must be a nonempty directory path string")?,
            ),
        };
        let workspace = resolve_workspace(raw_workspace)?;
        ensure!(source == MODELS, "unknown AI options source");
        let _permit = self
            .agents
            .try_acquire()
            .context("AI is busy; try again when a request finishes")?;
        let budget = instance.budget();
        match instance.tool {
            Tool::OpenCode => {
                opencode::models(instance.command()?, budget, workspace.as_deref()).await
            }
            Tool::Codex => codex::models(instance.command()?, budget).await,
            Tool::Claude => Ok(vec![]),
        }
    }

    async fn execute(&self, ctx: ExecuteContext) -> Result<ExecuteOutput> {
        let started = Instant::now();
        let instance = self.require_instance(&ctx.instance_id)?;
        let action = match ctx.action_id.as_str() {
            PROMPT => PROMPT,
            CODE => CODE,
            _ => "unknown",
        };
        let log = ActionLog {
            tx: &ctx.log_tx,
            action,
            tool: instance.tool,
            started,
        };
        log.write(format_args!(
            "AI action started timeout_seconds={} model_requested={}",
            instance.budget().as_secs(),
            ctx.params.get("model").is_some()
        ));
        let result = self.execute_action(&instance, ctx.params, log).await;
        let outcome = match &result {
            Ok(_) if action == CODE => "dispatched",
            Ok(_) => "succeeded",
            Err(error) if error.is::<UncertainExecution>() => "unknown",
            Err(_) => "failed",
        };
        log.write(format_args!("AI action finished outcome={outcome}"));
        result
    }
}

impl AiPlugin {
    async fn execute_action(
        &self,
        instance: &Instance,
        params: Value,
        log: ActionLog<'_>,
    ) -> Result<ExecuteOutput> {
        ensure!(
            matches!(log.action, PROMPT | CODE),
            "unknown AI action"
        );
        let params: PromptParams =
            serde_json::from_value(params).map_err(|_| anyhow!("invalid AI prompt parameters"))?;
        let workspace = resolve_workspace(params.workspace_dir.as_deref())?;
        let code_workspace = match log.action {
            PROMPT => None,
            CODE => Some(
                workspace
                    .as_deref()
                    .context("ai.code requires workspaceDir")?,
            ),
            _ => unreachable!(),
        };
        ensure!(
            !params.prompt.trim().is_empty() && params.prompt.len() <= MAX_PROMPT_BYTES,
            "prompt must be nonempty and at most 64 KiB"
        );
        ensure!(!params.prompt.contains('\0'), "prompt must not contain NUL");
        ensure!(
            params.model.as_deref().is_none_or(valid_model_id),
            "invalid AI model ID"
        );

        let tool = instance.tool;
        let _permit = self
            .agents
            .try_acquire()
            .context("AI is busy; try again when a request finishes")?;
        let budget = instance.budget();
        if let Some(workspace) = code_workspace {
            let output = match tool {
                Tool::OpenCode => {
                    opencode::dispatch(instance.command()?, budget, workspace, params, log).await?
                }
                Tool::Claude => {
                    claude::dispatch(instance.command()?, budget, workspace, params).await?
                }
                Tool::Codex => codex::dispatch(budget, workspace, params).await?,
            };
            return Ok(ExecuteOutput {
                output,
                artifacts: vec![],
            });
        }
        let command = instance.command()?;
        let workspace = workspace.as_deref();
        let reply = match tool {
            Tool::OpenCode => opencode::prompt(command, budget, workspace, params, log).await?,
            Tool::Codex => codex::prompt(command, budget, workspace, params).await?,
            Tool::Claude => claude::prompt(command, budget, workspace, params).await?,
        };
        ensure!(
            !reply.text.trim().is_empty(),
            "AI tool returned no text reply"
        );
        ensure!(
            reply.text.len() <= MAX_PROMPT_BYTES,
            "AI reply exceeds the 64 KiB text limit"
        );
        Ok(ExecuteOutput {
            output: json!({
                "text": reply.text,
                "tool": tool.id(),
                "model": reply.model,
                "provider": reply.provider,
                "stopReason": reply.stop_reason,
            }),
            artifacts: vec![],
        })
    }
}
