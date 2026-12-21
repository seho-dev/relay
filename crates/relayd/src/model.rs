use relay_sdk::{ContextArtifact, ExecuteOutput};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Instance {
    #[serde(default)]
    pub id: String,
    pub plugin_id: String,
    pub name: String,
    pub config: Value,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Trigger {
    pub instance_id: String,
    pub trigger_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Step {
    pub id: String,
    pub instance_id: String,
    pub action_id: String,
    pub params: Value,
    #[serde(default)]
    pub execution_mode: ExecutionMode,
    #[serde(default)]
    pub when: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionMode {
    #[default]
    Auto,
    Manual,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Workflow {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub trigger: Option<Trigger>,
    pub steps: Vec<Step>,
}

fn enabled_by_default() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepResult {
    pub id: String,
    pub status: String,
    pub resolved_config: Value,
    pub output: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickActionRecord {
    pub instance_id: String,
    pub action_id: String,
    pub params: Value,
    pub result: Option<ExecuteOutput>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub workflow: Workflow,
    pub trigger: Value,
    pub status: String,
    pub cursor: usize,
    pub approve_all: bool,
    pub resolved_config: Option<Value>,
    pub steps: Vec<StepResult>,
    pub artifacts: Vec<ContextArtifact>,
    pub logs: Vec<String>,
    pub quick_actions: Vec<QuickActionRecord>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub run_id: String,
    pub kind: String,
    pub data: Value,
}
