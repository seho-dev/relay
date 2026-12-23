mod api;
mod manifest;
mod trigger;

use anyhow::{anyhow, ensure, Result};
use api::{Api, Config};
use async_trait::async_trait;
use relay_sdk::{ExecuteContext, ExecuteOutput, PluginHandler, PluginManifest, TriggerEmitter};
use serde_json::Value;
use std::{collections::HashMap, time::Duration};
use tokio::{sync::Mutex, task::JoinHandle};

struct Instance {
    api: Api,
    task: JoinHandle<()>,
}
impl Drop for Instance {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct GitLabPlugin {
    instances: Mutex<HashMap<String, Instance>>,
}

#[async_trait]
impl PluginHandler for GitLabPlugin {
    fn describe(&self) -> PluginManifest {
        manifest::describe()
    }

    async fn start_instance(
        &self,
        instance_id: &str,
        config: Value,
        emitter: TriggerEmitter,
    ) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(4), async {
            let config: Config =
                serde_json::from_value(config).map_err(|_| anyhow!("invalid GitLab config"))?;
            let api = Api::new(&config)?;
            let mut instances = self.instances.lock().await;
            ensure!(
                !instances.contains_key(instance_id),
                "instance already running"
            );
            let user_id = api.identity().await?;
            let task = tokio::spawn(trigger::poll(
                api.clone(),
                user_id,
                instance_id.to_owned(),
                emitter,
                Duration::from_secs(config.poll_interval_seconds),
            ));
            instances.insert(instance_id.to_owned(), Instance { api, task });
            Ok(())
        })
        .await
        .map_err(|_| anyhow!("GitLab startup deadline exceeded"))?
    }

    async fn stop_instance(&self, instance_id: &str) -> Result<()> {
        if let Some(mut instance) = self.instances.lock().await.remove(instance_id) {
            instance.task.abort();
            let _ = (&mut instance.task).await;
        }
        Ok(())
    }

    async fn execute(&self, ctx: ExecuteContext) -> Result<ExecuteOutput> {
        let api = self
            .instances
            .lock()
            .await
            .get(&ctx.instance_id)
            .ok_or_else(|| anyhow!("instance not running"))?
            .api
            .clone();
        let output = api.execute(&ctx.action_id, ctx.params).await?;
        // Reserve room for JSON escaping, the RPC envelope and caller execution IDs.
        if serde_json::to_vec(&output)?.len() > 256 * 1024 {
            let message = "GitLab output too large";
            if matches!(
                ctx.action_id.as_str(),
                "gitlab.create_issue_note"
                    | "gitlab.reply_discussion"
                    | "gitlab.add_discussion_reaction"
            ) {
                return Err(relay_sdk::UncertainExecution(format!(
                    "{message}; write outcome unknown; do not retry automatically"
                ))
                .into());
            }
            return Err(anyhow!("{message}"));
        }
        Ok(ExecuteOutput {
            output,
            artifacts: vec![],
        })
    }
}

#[cfg(test)]
mod tests;
