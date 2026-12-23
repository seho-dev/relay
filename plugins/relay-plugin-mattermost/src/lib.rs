mod api;
mod manifest;
mod trigger;

use anyhow::{anyhow, bail, ensure, Result};
use api::{id_field, Api, DEADLINE};
use async_trait::async_trait;
use relay_sdk::{ExecuteContext, ExecuteOutput, PluginHandler, PluginManifest, TriggerEmitter};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};
use tokio::{sync::Mutex, task::JoinHandle, time::timeout};

struct Instance {
    api: Arc<Api>,
    worker: JoinHandle<()>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

#[derive(Default)]
pub struct MattermostPlugin {
    instances: Mutex<HashMap<String, Instance>>,
}

#[async_trait]
impl PluginHandler for MattermostPlugin {
    fn describe(&self) -> PluginManifest {
        manifest::describe()
    }

    async fn start_instance(
        &self,
        instance_id: &str,
        config: Value,
        emitter: TriggerEmitter,
    ) -> Result<()> {
        timeout(DEADLINE, async {
            let mut instances = self.instances.lock().await;
            ensure!(
                !instances.contains_key(instance_id),
                "instance already running"
            );
            let api = Arc::new(Api::open(config).await?);
            let worker = tokio::spawn(trigger::worker(
                api.clone(),
                instance_id.to_owned(),
                emitter,
            ));
            instances.insert(instance_id.to_owned(), Instance { api, worker });
            anyhow::Ok(())
        })
        .await
        .map_err(|_| anyhow!("Mattermost identity confirmation timed out"))?
    }

    async fn stop_instance(&self, instance_id: &str) -> Result<()> {
        let instance = self.instances.lock().await.remove(instance_id);
        if let Some(mut instance) = instance {
            instance.worker.abort();
            let _ = (&mut instance.worker).await;
        }
        Ok(())
    }

    async fn execute(&self, ctx: ExecuteContext) -> Result<ExecuteOutput> {
        timeout(DEADLINE, self.execute_action(ctx))
            .await
            .map_err(|_| anyhow!("Mattermost action timed out"))?
    }
}

impl MattermostPlugin {
    async fn execute_action(&self, ctx: ExecuteContext) -> Result<ExecuteOutput> {
        let api = self
            .instances
            .lock()
            .await
            .get(&ctx.instance_id)
            .ok_or_else(|| anyhow!("instance not running"))?
            .api
            .clone();
        let (field, prefix, suffix) = match ctx.action_id.as_str() {
            "mattermost.get_channel" => ("channelId", "channels/", ""),
            "mattermost.list_team_channels" => ("teamId", "users/me/teams/", "/channels"),
            "mattermost.get_thread" => ("postId", "posts/", "/thread"),
            _ => bail!("unknown Mattermost action"),
        };
        ensure!(
            ctx.params.as_object().is_some_and(|p| p.len() == 1),
            "expected one action parameter"
        );
        let path = format!("{prefix}{}{suffix}", id_field(&ctx.params, field)?);
        let output = api.get(&path).await?;
        Ok(ExecuteOutput {
            output,
            artifacts: vec![],
        })
    }
}
