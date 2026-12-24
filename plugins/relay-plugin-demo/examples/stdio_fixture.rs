use relay_plugin_demo::DemoPlugin;
use relay_sdk::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::Mutex;

struct Fixture {
    plugin: DemoPlugin,
    /// Emitter per started instance, kept after a stop so a late report can be
    /// produced for an instance the host already stopped.
    emitters: Mutex<HashMap<String, TriggerEmitter>>,
}

impl Fixture {
    async fn report_health(&self, instance_id: &str, op: &str) -> anyhow::Result<()> {
        let health = match op {
            "starting" => ListenerHealth::Starting,
            "healthy" => ListenerHealth::Healthy,
            "degraded" => ListenerHealth::Degraded,
            "failed" => ListenerHealth::Failed,
            other => anyhow::bail!("unknown health op {other}"),
        };
        let emitter = self
            .emitters
            .lock()
            .await
            .get(instance_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown instance {instance_id}"))?;
        emitter.report_health(instance_id, health).await
    }
}

#[async_trait::async_trait]
impl PluginHandler for Fixture {
    fn describe(&self) -> PluginManifest {
        self.plugin.describe()
    }
    async fn start_instance(
        &self,
        id: &str,
        config: Value,
        emitter: TriggerEmitter,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(config["name"] != "Rejected", "plugin rejected reload");
        self.emitters
            .lock()
            .await
            .insert(id.into(), emitter.clone());
        for seq in 0..config["startupBurst"].as_u64().unwrap_or(0) {
            emitter
                .emit(TriggerEvent {
                    instance_id: id.into(),
                    trigger_id: "demo.ping".into(),
                    payload: json!(seq),
                })
                .await?;
        }
        if let Some(delay) = config["startDelayMs"].as_u64() {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(delay) = config["lateAfterStop"].as_u64() {
            let id = id.to_owned();
            let emitter = emitter.clone();
            let marker = config["lateMarker"].as_str().map(str::to_owned);
            let companion = config["lateCompanion"].as_str().map(str::to_owned);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                if let Some(marker) = marker {
                    let _ = std::fs::write(marker, "late");
                }
                let _ = emitter
                    .emit(TriggerEvent {
                        instance_id: id,
                        trigger_id: "demo.ping".into(),
                        payload: json!({"text":"late","count":1}),
                    })
                    .await;
                if let Some(companion) = companion {
                    let _ = emitter
                        .emit(TriggerEvent {
                            instance_id: companion,
                            trigger_id: "demo.ping".into(),
                            payload: json!({"text":"late","count":1}),
                        })
                        .await;
                }
            });
        }
        if config["reportHealth"].as_bool() == Some(true) {
            emitter.report_health(id, ListenerHealth::Healthy).await?;
        }
        self.plugin.start_instance(id, config, emitter).await
    }
    async fn stop_instance(&self, id: &str) -> anyhow::Result<()> {
        if id.contains("slow-stop") {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        if id.contains("reject-stop") {
            anyhow::bail!("fixture rejected stop");
        }
        self.plugin.stop_instance(id).await
    }
    async fn resolve_options(
        &self,
        id: &str,
        source: &str,
        state: Value,
    ) -> anyhow::Result<Vec<SelectOption>> {
        self.plugin.resolve_options(id, source, state).await
    }
    async fn execute(&self, ctx: ExecuteContext) -> anyhow::Result<ExecuteOutput> {
        if ctx.params["crash"] == true {
            std::process::exit(23);
        }
        if ctx.params["hang"] == true {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
        if ctx.params["holdLog"] == true {
            ctx.log_tx.send("fixture held log".into()).await?;
            // Keep a sender alive past the handler on purpose: the host must
            // not wait for the log channel to close before it gets the reply.
            let held = ctx.log_tx.clone();
            tokio::spawn(async move {
                let _held = held;
                std::future::pending::<()>().await;
            });
        }
        if let Some(delay) = ctx.params["delayMs"].as_u64() {
            ctx.log_tx.send("fixture delayed execute".into()).await?;
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if let Some(op) = ctx.params["healthOp"].as_str() {
            let target = ctx.params["healthTarget"]
                .as_str()
                .unwrap_or(ctx.instance_id.as_str())
                .to_owned();
            self.report_health(&target, op).await?;
        }
        self.plugin.execute(ctx).await
    }
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    relay_sdk::serve(std::sync::Arc::new(Fixture {
        plugin: DemoPlugin::default(),
        emitters: Mutex::new(HashMap::new()),
    }))
    .await
}
