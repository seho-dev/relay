mod acp;
mod claude;
mod codex;
mod opencode;

use anyhow::{anyhow, bail, ensure, Context, Result};
use async_trait::async_trait;
use relay_sdk::{
    ActionDef, ExecuteContext, ExecuteOutput, PluginHandler, PluginManifest, PluginType,
    SelectOption, TriggerEmitter, DEFAULT_RPC_TIMEOUT_SECONDS, PROTOCOL_VERSION,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::{
    collections::{hash_map::Entry, HashMap},
    path::Path,
    sync::Mutex,
    time::Duration,
};
use tokio::{process::Command, sync::Semaphore};

const PROMPT: &str = "acp.prompt";
const CODE: &str = "acp.code";
const MODELS: &str = "models";
const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_MODEL_BYTES: usize = 512;

fn valid_model_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= MAX_MODEL_BYTES
}

struct Tool {
    id: &'static str,
    label: &'static str,
    adapter_command: &'static str,
    args: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
}

const TOOLS: [Tool; 3] = [
    Tool {
        id: "claude-code",
        label: "Claude Code",
        adapter_command: "claude-agent-acp",
        args: &[],
        env: &[],
    },
    Tool {
        id: "codex",
        label: "Codex",
        adapter_command: "codex-acp",
        args: &[],
        env: &[("INITIAL_AGENT_MODE", "read-only")],
    },
    Tool {
        id: "opencode",
        label: "OpenCode",
        adapter_command: "opencode",
        args: &["acp"],
        env: &[
            ("OPENCODE_DB", ":memory:"),
            ("OPENCODE_DISABLE_PROJECT_CONFIG", "1"),
            ("OPENCODE_DISABLE_CLAUDE_CODE", "1"),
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

    fn configure_adapter(&self, command: &mut Command, workspace: Option<&str>) {
        command.args(self.args).envs(self.env.iter().copied());
        if self.id == "codex" {
            let mut config = json!({
                "approval_policy": "on-request",
                "approvals_reviewer": "user",
                "sandbox_mode": "read-only"
            });
            if let Some(workspace) = workspace {
                // Do not let the adapter auto-trust the selected workspace.
                config["projects"] = json!({workspace: {"trust_level": "untrusted"}});
            }
            command.env("CODEX_CONFIG", config.to_string());
        }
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
                    "persistSession":false,
                    "settingSources":["user"],
                    "settings":{"disableAllHooks":true}
                }}),
            )])
        })
    }
}

fn is_executable(path: &Path) -> bool {
    path.metadata().is_ok_and(|metadata| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return false;
            }
        }
        metadata.is_file()
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstanceConfig {
    tool: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PromptParams {
    model: Option<String>,
    prompt: String,
}

fn prompt_action(id: &str, name: &str, required: &[&str]) -> ActionDef {
    ActionDef {
        id: id.into(),
        name: name.into(),
        schema: json!({
            "type":"object","additionalProperties":false,
            "properties":{
                "model":{"type":"string","title":"Model","minLength":1,"maxLength":MAX_MODEL_BYTES,
                         "x-widget":"select","x-options-source":MODELS,"x-depends-on":["workspaceDir"]},
                "workspaceDir":{"type":"string","title":"Workspace directory","minLength":1},
                "prompt":{"type":"string","title":"Prompt","minLength":1,"maxLength":MAX_PROMPT_BYTES}
            },"required":required
        }),
    }
}

fn workspace_dir(value: Option<&Value>) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let path = value
        .as_str()
        .filter(|path| !path.is_empty())
        .context("workspaceDir must be a nonempty directory path string")?;
    let path = Path::new(path);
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
    tool: &'static Tool,
    path: String,
    timeout_seconds: Option<u64>,
}

impl Instance {
    fn command(&self, name: &str) -> Result<Command> {
        let executable = std::env::split_paths(&self.path)
            .map(|dir| dir.join(name))
            .find(|path| is_executable(path))
            .with_context(|| {
                format!(
                    "{} requires `{name}` in an absolute directory in the instance PATH",
                    self.tool.label
                )
            })?;
        let mut command = Command::new(executable);
        command.env("PATH", &self.path);
        Ok(command)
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
            r#type: Some(PluginType::Ai),
            name: "Local ACP".into(),
            config_schema: json!({
                "type":"object","additionalProperties":false,
                "properties":{
                    "tool":{"type":"string","title":"Tool","enum":TOOLS.map(|tool| tool.id)},
                    "path":{"type":"string","title":"PATH","minLength":1}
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
        ensure!(config.is_object(), "ACP instance config must be an object");
        let config: InstanceConfig =
            serde_json::from_value(config).context("invalid ACP instance config")?;
        let tool = Tool::get(&config.tool)?;
        ensure!(
            !config.path.contains('\0'),
            "ACP instance PATH must not contain NUL"
        );
        ensure!(
            !config.path.is_empty()
                && std::env::split_paths(&config.path).all(|dir| dir.is_absolute()),
            "ACP instance PATH must contain only nonempty absolute entries"
        );
        let mut instances = self.instances.lock().unwrap();
        let Entry::Vacant(entry) = instances.entry(id.into()) else {
            bail!("instance already running");
        };
        entry.insert(Instance {
            tool,
            path: config.path,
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
        ensure!(form_state.is_object(), "ACP formState must be an object");
        let workspace = workspace_dir(form_state.get("workspaceDir"))?;
        ensure!(source == MODELS, "unknown ACP options source");
        let tool = instance.tool;
        let _permit = self
            .agents
            .try_acquire()
            .context("ACP is busy; try again when a request finishes")?;
        let budget = instance.budget();
        let command = instance.command(tool.adapter_command)?;
        Ok(acp::models(tool, command, budget, workspace.as_deref())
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
        let mut params = ctx.params;
        let fields = params
            .as_object_mut()
            .context("invalid ACP prompt parameters")?;
        let workspace = workspace_dir(fields.remove("workspaceDir").as_ref())?;
        let code_workspace = match ctx.action_id.as_str() {
            PROMPT => None,
            CODE => Some(
                workspace
                    .as_deref()
                    .context("acp.code requires workspaceDir")?,
            ),
            _ => bail!("unknown ACP action"),
        };
        ensure!(
            fields.get("model") != Some(&Value::Null),
            "model must be a model ID or omitted"
        );
        let params: PromptParams =
            serde_json::from_value(params).map_err(|_| anyhow!("invalid ACP prompt parameters"))?;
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
        if let Some(workspace) = code_workspace {
            let output = match tool.id {
                "opencode" => {
                    opencode::dispatch(instance.command("opencode")?, budget, workspace, params)
                        .await?
                }
                "claude-code" => {
                    claude::dispatch(instance.command("claude")?, budget, workspace, params).await?
                }
                "codex" => codex::dispatch(budget, workspace, params).await?,
                _ => bail!("unsupported code tool"),
            };
            return Ok(ExecuteOutput {
                output,
                artifacts: vec![],
            });
        }
        let reply = acp::prompt(
            tool,
            instance.command(tool.adapter_command)?,
            budget,
            workspace.as_deref(),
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
