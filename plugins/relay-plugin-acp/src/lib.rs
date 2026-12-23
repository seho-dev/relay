mod acp;
mod claude;
mod codex;
mod opencode;

use anyhow::{anyhow, bail, ensure, Context, Result};
use async_trait::async_trait;
use relay_sdk::{
    ActionDef, ExecuteContext, ExecuteOutput, PluginHandler, PluginManifest, SelectOption,
    TriggerEmitter, DEFAULT_RPC_TIMEOUT_SECONDS, PROTOCOL_VERSION,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{
    collections::{hash_map::Entry, HashMap},
    path::PathBuf,
    sync::Mutex,
    time::Duration,
};
use tokio::sync::Semaphore;

const PROMPT: &str = "acp.prompt";
const CODE: &str = "acp.code";
const MODELS: &str = "models";
const CODE_MODELS: &str = "code-models";
const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_MODEL_BYTES: usize = 512;

fn valid_model_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= MAX_MODEL_BYTES
}

struct Tool {
    id: &'static str,
    label: &'static str,
    command: &'static str,
    code_command: &'static str,
    args: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
}

const TOOLS: [Tool; 3] = [
    Tool {
        id: "claude-code",
        label: "Claude Code",
        command: "claude-agent-acp",
        code_command: "claude",
        args: &[],
        env: &[],
    },
    Tool {
        id: "codex",
        label: "Codex",
        command: "codex-acp",
        code_command: "codex",
        args: &[],
        env: &[
            ("INITIAL_AGENT_MODE", "read-only"),
            (
                "CODEX_CONFIG",
                r#"{"approval_policy":"on-request","approvals_reviewer":"user","sandbox_mode":"read-only"}"#,
            ),
        ],
    },
    Tool {
        id: "opencode",
        label: "OpenCode",
        command: "opencode",
        code_command: "opencode",
        args: &["acp"],
        env: &[
            ("OPENCODE_DB", ":memory:"),
            ("OPENCODE_DISABLE_PROJECT_CONFIG", "1"),
            (
                "OPENCODE_CONFIG_CONTENT",
                r#"{"policies":[{"action":"tool.use","resource":"*","effect":"deny"}]}"#,
            ),
        ],
    },
];

impl Tool {
    fn get(id: &str) -> Result<&'static Self> {
        TOOLS
            .iter()
            .find(|tool| tool.id == id)
            .context("unsupported ACP tool")
    }

    fn find_executable(command: &str) -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(command))
            .find(|path| {
                path.metadata().is_ok_and(|m| {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if m.permissions().mode() & 0o111 == 0 {
                            return false;
                        }
                    }
                    m.is_file()
                })
            })
    }

    fn executable(&self, command: &str) -> Result<PathBuf> {
        Self::find_executable(command)
            .with_context(|| format!("{} requires {command} on PATH", self.label))
    }

    fn provider<'a>(&self, model: &'a str) -> Option<&'a str> {
        if self.id != "opencode" {
            return None;
        }
        let (provider, model) = model.split_once('/')?;
        (!provider.is_empty() && !model.is_empty()).then_some(provider)
    }

    fn session_meta(&self) -> Option<Map<String, Value>> {
        (self.id == "claude-code").then(|| {
            Map::from_iter([(
                "claudeCode".into(),
                json!({"options":{
                    "tools":[],
                    "allowDangerouslySkipPermissions":false,
                    "strictMcpConfig":true,
                    "persistSession":false
                }}),
            )])
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InstanceConfig {
    tool: String,
    workspace_dir: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PromptParams {
    model: Option<String>,
    prompt: String,
}

fn prompt_action(id: &str, name: &str, source: &str) -> ActionDef {
    ActionDef {
        id: id.into(),
        name: name.into(),
        schema: json!({
            "type":"object","additionalProperties":false,
            "properties":{
                "model":{"type":"string","title":"Model","minLength":1,"maxLength":MAX_MODEL_BYTES,
                         "x-widget":"select","x-options-source":source},
                "prompt":{"type":"string","title":"Prompt","minLength":1,"maxLength":MAX_PROMPT_BYTES}
            },"required":["prompt"]
        }),
    }
}

fn workspace_dir(path: PathBuf) -> Result<String> {
    ensure!(path.is_absolute(), "workspaceDir must be absolute");
    let path = path.canonicalize().context("resolve workspaceDir")?;
    ensure!(path.is_dir(), "workspaceDir must be an existing directory");
    path.into_os_string()
        .into_string()
        .map_err(|_| anyhow!("canonical workspaceDir must be UTF-8"))
}

#[derive(Clone)]
struct Instance {
    tool: &'static Tool,
    timeout_seconds: Option<u64>,
    workspace_dir: Option<String>,
}

impl Instance {
    fn code_workspace(&self) -> Result<&str> {
        let workspace = self
            .workspace_dir
            .as_deref()
            .context("acp.code and code-models require instance workspaceDir")?;
        ensure!(
            std::path::Path::new(workspace).is_dir(),
            "configured workspaceDir no longer exists as a directory"
        );
        Ok(workspace)
    }

    fn budget(&self) -> Duration {
        Duration::from_secs(self.timeout_seconds.unwrap_or(DEFAULT_RPC_TIMEOUT_SECONDS))
    }
}

pub struct AcpPlugin {
    instances: Mutex<HashMap<String, Instance>>,
    agents: Semaphore,
}

impl Default for AcpPlugin {
    fn default() -> Self {
        Self {
            instances: Mutex::default(),
            agents: Semaphore::new(4),
        }
    }
}

impl AcpPlugin {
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
impl PluginHandler for AcpPlugin {
    fn describe(&self) -> PluginManifest {
        PluginManifest {
            id: "acp".into(),
            protocol_version: PROTOCOL_VERSION,
            host_version: "^0.1".into(),
            name: "Local ACP".into(),
            config_schema: json!({
                "type":"object","additionalProperties":false,
                "properties":{
                    "tool":{"type":"string","title":"Tool","enum":TOOLS.map(|tool| tool.id)},
                    "workspaceDir":{"type":"string","title":"Workspace directory","minLength":1}
                },
                "required":["tool"]
            }),
            triggers: vec![],
            actions: vec![
                prompt_action(PROMPT, "Prompt local model", MODELS),
                prompt_action(CODE, "Dispatch coding task", CODE_MODELS),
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
        ensure!(config.is_object(), "ACP instance config must be an object");
        ensure!(
            config.get("workspaceDir") != Some(&Value::Null),
            "workspaceDir must be a directory path or omitted"
        );
        let config: InstanceConfig =
            serde_json::from_value(config).context("invalid ACP instance config")?;
        let tool = Tool::get(&config.tool)?;
        let workspace_dir = config.workspace_dir.map(workspace_dir).transpose()?;
        if workspace_dir.is_none() || Tool::find_executable(tool.code_command).is_none() {
            tool.executable(tool.command)?;
        }
        let mut instances = self.instances.lock().unwrap();
        let Entry::Vacant(entry) = instances.entry(id.into()) else {
            bail!("instance already running");
        };
        entry.insert(Instance {
            tool,
            timeout_seconds,
            workspace_dir,
        });
        Ok(())
    }

    async fn stop_instance(&self, id: &str) -> Result<()> {
        self.instances.lock().unwrap().remove(id);
        Ok(())
    }

    async fn resolve_options(&self, id: &str, source: &str, _: Value) -> Result<Vec<SelectOption>> {
        let instance = self.require_instance(id)?;
        let workspace = match source {
            MODELS => None,
            CODE_MODELS => Some(instance.code_workspace()?),
            _ => bail!("unknown ACP options source"),
        };
        let tool = instance.tool;
        let _permit = self
            .agents
            .try_acquire()
            .context("ACP is busy; try again when a request finishes")?;
        let budget = instance.budget();
        let executable = match (tool.id, workspace) {
            ("opencode", Some(workspace)) => {
                let executable = tool.executable(tool.code_command)?;
                return opencode::models(&executable, budget, workspace).await;
            }
            ("codex", Some(_)) => return codex::models(budget).await,
            ("claude-code", Some(_)) => {
                let Some(executable) = Tool::find_executable(tool.command) else {
                    return Ok(vec![]);
                };
                executable
            }
            _ => tool.executable(tool.command)?,
        };
        Ok(acp::models(tool, &executable, budget)
            .await?
            .into_iter()
            .map(|model| SelectOption {
                label: model.name,
                value: json!(model.id),
            })
            .collect())
    }

    async fn execute(&self, ctx: ExecuteContext) -> Result<ExecuteOutput> {
        let instance = self.require_instance(&ctx.instance_id)?;
        let workspace = match ctx.action_id.as_str() {
            PROMPT => None,
            CODE => Some(instance.code_workspace()?),
            _ => bail!("unknown ACP action"),
        };
        ensure!(
            ctx.params.get("model") != Some(&Value::Null),
            "model must be a model ID or omitted"
        );
        let params: PromptParams = serde_json::from_value(ctx.params)
            .map_err(|_| anyhow!("invalid ACP prompt parameters"))?;
        ensure!(
            !params.prompt.trim().is_empty() && params.prompt.len() <= MAX_PROMPT_BYTES,
            "prompt must be nonempty and at most 64 KiB"
        );
        ensure!(
            params.model.as_deref().is_none_or(valid_model_id),
            "invalid ACP model ID"
        );

        let tool = instance.tool;
        let _permit = self
            .agents
            .try_acquire()
            .context("ACP is busy; try again when a request finishes")?;
        let budget = instance.budget();
        if let Some(workspace) = workspace {
            let output = match tool.id {
                "opencode" => {
                    let executable = tool.executable(tool.code_command)?;
                    opencode::dispatch(&executable, budget, workspace, params).await?
                }
                "claude-code" => {
                    let executable = tool.executable(tool.code_command)?;
                    claude::dispatch(&executable, budget, workspace, params).await?
                }
                "codex" => codex::dispatch(budget, workspace, params).await?,
                _ => bail!("unsupported code tool"),
            };
            return Ok(ExecuteOutput {
                output,
                artifacts: vec![],
            });
        }
        let executable = tool.executable(tool.command)?;
        let reply = acp::prompt(
            tool,
            &executable,
            budget,
            params.model.as_deref(),
            &params.prompt,
        )
        .await?;
        ensure!(!reply.text.trim().is_empty(), "ACP returned no text reply");
        let provider = reply
            .model
            .as_deref()
            .and_then(|model| tool.provider(model));
        Ok(ExecuteOutput {
            output: json!({"text":reply.text,"tool":tool.id,"model":reply.model,"provider":provider,"stopReason":reply.stop_reason}),
            artifacts: vec![],
        })
    }
}
