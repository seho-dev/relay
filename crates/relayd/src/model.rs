use relay_sdk::{ContextArtifact, ExecuteOutput};
use serde::{Deserialize, Serialize};
use serde_json::Value;

macro_rules! status {
    ($name:ident {$($variant:ident => $wire:literal),* $(,)?}) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {$(#[serde(rename=$wire)] $variant),*}
    }
}
status!(PluginStatus {Ready=>"ready",Stopped=>"stopped",Failed=>"failed"});
status!(InstanceStatus {Running=>"running",Stopped=>"stopped",Failed=>"failed"});
status!(RunStatus {Running=>"running",WaitingApproval=>"waiting_approval",Completed=>"completed",Filtered=>"filtered",Failed=>"failed",Unknown=>"unknown",Archived=>"archived"});
status!(StepStatus {Running=>"running",Completed=>"completed",Skipped=>"skipped",Failed=>"failed",Unknown=>"unknown"});
status!(QuickActionStatus {Running=>"running",Completed=>"completed",Failed=>"failed",Unknown=>"unknown"});
status!(EventKind {State=>"state",Log=>"log",Plugin=>"plugin",Instance=>"instance",ListenerHealth=>"listener_health",Resync=>"resync"});

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginState {
    pub plugin_id: String,
    pub status: PluginStatus,
    pub last_error: Option<String>,
}

/// On-disk package status, independent of the plugin's runtime state.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInstallation {
    pub plugin_id: String,
    pub pending_removal: bool,
    pub restart_required: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceState {
    pub instance_id: String,
    pub status: InstanceStatus,
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listener_health: Option<relay_sdk::ListenerHealth>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Instance {
    #[serde(default)]
    pub id: String,
    pub plugin_id: String,
    pub name: String,
    pub config: Value,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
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
    #[serde(default)]
    pub when_false: WhenFalse,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionMode {
    #[default]
    Auto,
    Manual,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WhenFalse {
    #[default]
    Skip,
    Stop,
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
    pub execution_id: Option<String>,
    pub id: String,
    pub status: StepStatus,
    pub error: Option<String>,
    pub resolved_config: Value,
    pub output: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickActionRecord {
    pub execution_id: String,
    pub status: QuickActionStatus,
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
    pub status: RunStatus,
    pub cursor: usize,
    pub approve_all: bool,
    pub resolved_config: Option<Value>,
    pub steps: Vec<StepResult>,
    pub artifacts: Vec<ContextArtifact>,
    pub logs: Vec<String>,
    pub quick_actions: Vec<QuickActionRecord>,
    pub error: Option<String>,
    pub created_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    pub kind: EventKind,
    pub data: Value,
}
