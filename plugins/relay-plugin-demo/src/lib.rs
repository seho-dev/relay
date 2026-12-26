use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use relay_sdk::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio::{sync::Mutex, task::JoinHandle};

struct Instance {
    config: Value,
    emitter: TriggerEmitter,
    timer: Option<JoinHandle<()>>,
}

#[derive(Default)]
pub struct DemoPlugin {
    instances: Mutex<HashMap<String, Instance>>,
}

impl DemoPlugin {
    pub async fn ping(&self, instance_id: &str, payload: Value) -> Result<()> {
        let emitter = self
            .instances
            .lock()
            .await
            .get(instance_id)
            .ok_or_else(|| anyhow!("instance not running"))?
            .emitter
            .clone();
        emitter
            .emit(TriggerEvent {
                instance_id: instance_id.into(),
                trigger_id: "demo.ping".into(),
                payload,
            })
            .await
    }
}

#[async_trait]
impl PluginHandler for DemoPlugin {
    fn describe(&self) -> PluginManifest {
        PluginManifest {
            id: "demo".into(),
            protocol_version: PROTOCOL_VERSION,
            host_version: "^0.1".into(),
            r#type: None,
            name: "Demo".into(),
            config_schema: json!({"type":"object","properties":{
                "name":{"type":"string","title":"Name","x-widget":"text",
                        "description":"Name included in generated items and used as the dynamic choice value."},
                "token":{"type":"string","title":"Token","x-widget":"secret",
                         "description":"Sample secret value. The demo does not use it for authentication."},
                "prefix":{"type":"string","title":"Option prefix","x-widget":"text",
                          "description":"Text to prepend to the dynamic choice label, without changing its value."},
                "choice":{"type":"string","title":"Choice","x-widget":"select","x-options-source":"choices","x-depends-on":["prefix"],
                          "description":"Sample selection whose value is the instance's configured name."},
                "autoPing":{"type":"boolean","title":"Emit one ping",
                            "description":"Emit one demo.ping event after the instance starts."},
                "pingDelayMs":{"type":"integer","minimum":0,
                               "description":"Delay in milliseconds before the automatic ping. Defaults to 100 ms."}
            },"required":["name","token"]}),
            triggers: vec![TriggerDef {
                id: "demo.ping".into(),
                name: "Ping".into(),
                output_schema: None,
            }],
            actions: vec![
                ActionDef {
                    id: "demo.produce".into(),
                    name: "Produce".into(),
                    schema: json!({"type":"object","properties":{
                        "text":{"type":"string","description":"Text to include in the generated output."},
                        "count":{"type":"integer","description":"Integer to include in the generated output."}
                    }}),
                    output_schema: Some(json!({"type":"object","properties":{
                        "instance":{"type":"string","title":"Instance name",
                                    "description":"Configured name of the instance that generated the item."},
                        "params":{"type":"object","title":"Parameters","description":"Parameters supplied to the action.","properties":{
                            "text":{"type":"string","title":"Text","description":"Text supplied to the action."},
                            "count":{"type":"integer","title":"Count","description":"Count supplied to the action."}
                        }}
                    }})),
                },
                ActionDef {
                    id: "demo.consume".into(),
                    name: "Consume".into(),
                    schema: json!({"type":"object","properties":{
                        "message":{"type":"string","description":"Message to echo in the action output."},
                        "item":{"type":"object","description":"Object to echo in the action output."}
                    }}),
                    output_schema: Some(json!({"type":"object","properties":{
                        "message":{"type":"string","title":"Message","description":"Message echoed from the action input."},
                        "item":{"type":"object","title":"Item","description":"Object echoed from the action input."}
                    }})),
                },
            ],
            quick_actions: vec![QuickActionDef {
                id: "demo.quick_note".into(),
                name: "Add note".into(),
                schema: json!({"type":"object","properties":{
                    "note":{"type":"string","description":"Note text to echo when a demo item artifact is available."}
                },"required":["note"]}),
                requires: vec!["demo.item".into()],
            }],
        }
    }

    async fn start_instance(
        &self,
        instance_id: &str,
        config: Value,
        emitter: TriggerEmitter,
    ) -> Result<()> {
        let mut instances = self.instances.lock().await;
        if instances.contains_key(instance_id) {
            bail!("instance already running");
        }
        let timer = if config["autoPing"].as_bool() == Some(true) {
            let emitter = emitter.clone();
            let id = instance_id.to_owned();
            let delay = config["pingDelayMs"].as_u64().unwrap_or(100);
            Some(tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                let _ = emitter
                    .emit(TriggerEvent {
                        instance_id: id,
                        trigger_id: "demo.ping".into(),
                        payload: json!({"automatic":true}),
                    })
                    .await;
            }))
        } else {
            None
        };
        instances.insert(
            instance_id.into(),
            Instance {
                config,
                emitter,
                timer,
            },
        );
        Ok(())
    }

    async fn stop_instance(&self, instance_id: &str) -> Result<()> {
        if let Some(instance) = self.instances.lock().await.remove(instance_id) {
            if let Some(timer) = instance.timer {
                timer.abort();
            }
        }
        Ok(())
    }

    async fn resolve_options(
        &self,
        instance_id: &str,
        source: &str,
        form_state: Value,
    ) -> Result<Vec<SelectOption>> {
        if source != "choices" {
            bail!("unknown options source");
        }
        let instances = self.instances.lock().await;
        let instance = instances
            .get(instance_id)
            .ok_or_else(|| anyhow!("instance not running"))?;
        let name = instance.config["name"].as_str().unwrap_or_default();
        let prefix = form_state["prefix"].as_str().unwrap_or_default();
        Ok(vec![SelectOption {
            label: format!("{prefix}{name}"),
            value: json!(name),
        }])
    }

    async fn execute(&self, ctx: ExecuteContext) -> Result<ExecuteOutput> {
        if !self.instances.lock().await.contains_key(&ctx.instance_id) {
            bail!("instance not running");
        }
        ctx.log_tx
            .send(format!("{} started", ctx.action_id))
            .await?;
        let result = match ctx.action_id.as_str() {
            "demo.produce" => {
                if let Some(payload) = ctx.params.get("triggerPayload") {
                    self.ping(&ctx.instance_id, payload.clone()).await?;
                }
                ctx.log_tx.send("producing item".into()).await?;
                let output = json!({"params":ctx.params,"instance":ctx.instance_config["name"]});
                ExecuteOutput {
                    artifacts: vec![ContextArtifact {
                        kind: "demo.item".into(),
                        data: output.clone(),
                    }],
                    output,
                }
            }
            "demo.consume" => ExecuteOutput {
                output: ctx.params,
                artifacts: vec![],
            },
            "demo.quick_note" => {
                if !ctx.artifacts.iter().any(|a| a.kind == "demo.item") {
                    bail!("demo.item required");
                }
                ExecuteOutput {
                    output: ctx.params,
                    artifacts: vec![],
                }
            }
            _ => bail!("unknown action"),
        };
        ctx.log_tx.send("completed".into()).await?;
        Ok(result)
    }
}
