use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub config_schema: Value,
    pub triggers: Vec<TriggerDef>,
    pub actions: Vec<ActionDef>,
    pub quick_actions: Vec<QuickActionDef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TriggerDef {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionDef {
    pub id: String,
    pub name: String,
    pub schema: Value,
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

#[derive(Clone)]
pub struct TriggerEmitter(pub mpsc::Sender<TriggerEvent>);

impl TriggerEmitter {
    pub async fn emit(&self, event: TriggerEvent) -> Result<()> {
        self.0.send(event).await?;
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
pub trait RelayPlugin: Send + Sync {
    fn describe(&self) -> PluginManifest;
    async fn start_instance(
        &self,
        instance_id: &str,
        config: Value,
        emitter: TriggerEmitter,
    ) -> Result<()>;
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
