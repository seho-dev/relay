use super::{model::Instance, store::SecretOperation, Kernel};
use anyhow::{anyhow, ensure, Result};
use relay_sdk::{SelectOption, MAX_INSTANCE_TIMEOUT_SECONDS};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

impl Kernel {
    pub fn instance_states(&self) -> Result<Vec<crate::model::InstanceState>> {
        use crate::model::{InstanceState, InstanceStatus, PluginStatus};
        let plugins: std::collections::HashMap<_, _> = self
            .plugin_states()
            .into_iter()
            .map(|s| (s.plugin_id.clone(), s))
            .collect();
        Ok(self
            .store
            .list::<Instance>("plugin_instances")?
            .iter()
            .map(|i| {
                let mut state = self
                    .instance_status
                    .lock()
                    .unwrap()
                    .get(&i.id)
                    .cloned()
                    .unwrap_or(InstanceState {
                        instance_id: i.id.clone(),
                        status: InstanceStatus::Stopped,
                        last_error: None,
                        listener_health: None,
                    });
                if !i.enabled {
                    if state.status != InstanceStatus::Failed {
                        state.status = InstanceStatus::Stopped;
                    }
                } else if let Some(plugin) = plugins.get(&i.plugin_id) {
                    if plugin.status != PluginStatus::Ready {
                        state.status = if plugin.status == PluginStatus::Stopped {
                            InstanceStatus::Stopped
                        } else {
                            InstanceStatus::Failed
                        };
                        state.last_error = plugin.last_error.clone();
                    }
                } else {
                    state.status = InstanceStatus::Failed;
                    state.last_error = Some(format!("plugin {} unavailable", i.plugin_id));
                }
                state.listener_health = if state.status == InstanceStatus::Running {
                    self.plugins
                        .get(&i.plugin_id)
                        .and_then(|plugin| plugin.listener_health(&i.id))
                } else {
                    None
                };
                state
            })
            .collect())
    }
    pub(super) fn record_instance_state(&self, instance: &Instance, result: &Result<()>) {
        use crate::model::{InstanceState, InstanceStatus};
        let state = InstanceState {
            instance_id: instance.id.clone(),
            status: if result.is_err() {
                InstanceStatus::Failed
            } else if instance.enabled {
                InstanceStatus::Running
            } else {
                InstanceStatus::Stopped
            },
            last_error: result.as_ref().err().map(|e| format!("{e:#}")),
            listener_health: None,
        };
        self.instance_status
            .lock()
            .unwrap()
            .insert(instance.id.clone(), state.clone());
        let _ = self.events.send(crate::model::Event {
            run_id: None,
            plugin_id: Some(instance.plugin_id.clone()),
            instance_id: Some(instance.id.clone()),
            kind: crate::model::EventKind::Instance,
            data: serde_json::json!(state),
        });
    }
    fn schema(&self, plugin_id: &str) -> Result<Value> {
        Ok(self.plugin(plugin_id)?.describe().config_schema)
    }
    pub(super) fn instance_plain(&self, id: &str) -> Result<Instance> {
        let mut instance: Instance = self.store.get("plugin_instances", id)?;
        self.store.secrets(
            &self.schema(&instance.plugin_id)?,
            &mut instance.config,
            SecretOperation::Decrypt,
        )?;
        Ok(instance)
    }
    pub fn instances(&self) -> Result<Vec<Instance>> {
        let mut instances = self.store.list::<Instance>("plugin_instances")?;
        for instance in &mut instances {
            self.store.secrets(
                &self.schema(&instance.plugin_id)?,
                &mut instance.config,
                SecretOperation::Redact,
            )?;
        }
        Ok(instances)
    }
    pub async fn save_instance(
        self: &Arc<Self>,
        instance: Instance,
        create: bool,
    ) -> Result<Instance> {
        let kernel = self.clone();
        self.operations
            .run(async move {
                let _guard = kernel.instances_lock.write().await;
                kernel.save_instance_locked(instance, create).await
            })
            .await
    }
    async fn save_instance_locked(&self, mut instance: Instance, create: bool) -> Result<Instance> {
        ensure!(
            instance
                .timeout_seconds
                .is_none_or(|seconds| (1..=MAX_INSTANCE_TIMEOUT_SECONDS).contains(&seconds)),
            "timeoutSeconds must be between 1 and {MAX_INSTANCE_TIMEOUT_SECONDS}"
        );
        if create && instance.id.is_empty() {
            instance.id = Uuid::new_v4().to_string();
        }
        ensure!(
            !instance.id.is_empty() && !instance.name.trim().is_empty(),
            "id and name required"
        );
        let old = self
            .store
            .list::<Instance>("plugin_instances")?
            .into_iter()
            .find(|i| i.id == instance.id);
        ensure!(create == old.is_none(), "instance existence conflict");
        if let Some(old) = &old {
            ensure!(old.plugin_id == instance.plugin_id, "plugin cannot change");
        }
        let schema = self.schema(&instance.plugin_id)?;
        if create {
            ensure!(
                !self.installations.is_pending_removal(&instance.plugin_id)?,
                "plugin is pending removal"
            );
        }
        if let Some(old) = &old {
            let old = self.instance_plain(&old.id)?;
            preserve_secrets(&schema, &mut instance.config, &old.config);
        }
        jsonschema::validate(&schema, &instance.config)
            .map_err(|_| anyhow!("invalid instance configuration"))?;
        let plugin = self.plugin(&instance.plugin_id)?;
        let mut stored = instance.clone();
        self.store
            .secrets(&schema, &mut stored.config, SecretOperation::Encrypt)?;
        self.store.put("plugin_instances", &instance.id, &stored)?;
        let result = async {
            if old.as_ref().is_some_and(|i| i.enabled) {
                plugin.stop_instance(&instance.id).await?;
            }
            if instance.enabled {
                plugin
                    .start_instance(
                        &instance.id,
                        instance.config.clone(),
                        instance.timeout_seconds,
                    )
                    .await?;
            }
            anyhow::Ok(())
        }
        .await;
        self.record_instance_state(&instance, &result);
        if let Err(error) = result {
            eprintln!("instance {}: {error:#}", instance.id);
        }
        self.store
            .secrets(&schema, &mut instance.config, SecretOperation::Redact)?;
        Ok(instance)
    }
    pub async fn delete_instance(self: &Arc<Self>, id: &str) -> Result<()> {
        let kernel = self.clone();
        let id = id.to_owned();
        self.operations
            .run(async move { kernel.delete_instance_inner(&id).await })
            .await
    }
    async fn delete_instance_inner(&self, id: &str) -> Result<()> {
        let _guard = self.instances_lock.write().await;
        let instance = self.instance_plain(id)?;
        if instance.enabled {
            if let Err(error) = self.plugin(&instance.plugin_id)?.stop_instance(id).await {
                eprintln!("stop {id}: {error:#}");
            }
        }
        self.instance_status.lock().unwrap().remove(id);
        self.store.delete("plugin_instances", id)
    }
    pub async fn toggle_instance(self: &Arc<Self>, id: &str) -> Result<Instance> {
        let kernel = self.clone();
        let id = id.to_owned();
        self.operations
            .run(async move {
                let _guard = kernel.instances_lock.write().await;
                let mut instance = kernel.instance_plain(&id)?;
                instance.enabled = !instance.enabled;
                kernel.save_instance_locked(instance, false).await
            })
            .await
    }
    pub async fn options(&self, id: &str, source: &str, state: Value) -> Result<Vec<SelectOption>> {
        let _guard = self.instances_lock.read().await;
        let instance = self.instance_plain(id)?;
        ensure!(instance.enabled, "instance disabled");
        self.plugin(&instance.plugin_id)?
            .resolve_options(id, source, state, instance.timeout_seconds)
            .await
    }
}

fn preserve_secrets(schema: &Value, value: &mut Value, old: &Value) {
    if schema["x-widget"] == "secret" {
        if value.is_null() {
            *value = old.clone();
        }
    } else if let Some(properties) = schema["properties"].as_object() {
        if let Some(object) = value.as_object_mut() {
            for (key, schema) in properties {
                if let Some(child) = object.get_mut(key) {
                    preserve_secrets(schema, child, &old[key]);
                }
            }
        }
    } else if let Some(items) = value.as_array_mut() {
        for (index, child) in items.iter_mut().enumerate() {
            preserve_secrets(&schema["items"], child, &old[index]);
        }
    }
}
