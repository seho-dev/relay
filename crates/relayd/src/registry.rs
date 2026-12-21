use super::{model::Instance, Kernel};
use anyhow::{anyhow, ensure, Context, Result};
use relay_sdk::{PluginManifest, RelayPlugin, SelectOption, TriggerEmitter};
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;

impl Kernel {
    pub(super) fn plugin(&self, id: &str) -> Result<&Arc<dyn RelayPlugin>> {
        self.registry.get(id).context("unknown plugin")
    }
    pub fn plugins(&self) -> Vec<PluginManifest> {
        self.registry.values().map(|p| p.describe()).collect()
    }
    fn schema(&self, plugin_id: &str) -> Result<Value> {
        Ok(self.plugin(plugin_id)?.describe().config_schema)
    }
    pub(super) fn instance_plain(&self, id: &str) -> Result<Instance> {
        let mut instance: Instance = self.store.get("plugin_instances", id)?;
        self.store.secrets(
            &self.schema(&instance.plugin_id)?,
            &mut instance.config,
            "decrypt",
        )?;
        Ok(instance)
    }
    pub fn instances(&self) -> Result<Vec<Instance>> {
        let mut instances = self.store.list::<Instance>("plugin_instances")?;
        for instance in &mut instances {
            self.store.secrets(
                &self.schema(&instance.plugin_id)?,
                &mut instance.config,
                "redact",
            )?;
        }
        Ok(instances)
    }
    pub async fn save_instance(&self, instance: Instance, create: bool) -> Result<Instance> {
        let _guard = self.instances_lock.write().await;
        self.save_instance_locked(instance, create).await
    }
    async fn save_instance_locked(&self, mut instance: Instance, create: bool) -> Result<Instance> {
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
        if let Some(old) = &old {
            let old = self.instance_plain(&old.id)?;
            preserve_secrets(&schema, &mut instance.config, &old.config);
        }
        jsonschema::validate(&schema, &instance.config).map_err(|e| anyhow!(e.to_string()))?;
        let plugin = self.plugin(&instance.plugin_id)?;
        let mut stored = instance.clone();
        self.store.secrets(&schema, &mut stored.config, "encrypt")?;
        if old.as_ref().is_some_and(|i| i.enabled) {
            plugin.stop_instance(&instance.id).await?;
        }
        stored.enabled = false;
        self.store.put("plugin_instances", &instance.id, &stored)?;
        if instance.enabled {
            let (tx, mut rx) = mpsc::channel(128);
            let mut pending = Vec::new();
            {
                let start = plugin.start_instance(
                    &instance.id,
                    instance.config.clone(),
                    TriggerEmitter(tx),
                );
                tokio::pin!(start);
                // Drain without waiting for dispatch, which may need the instance lock.
                // ponytail: buffer startup events only; spool to disk if bursts outgrow memory.
                loop {
                    tokio::select! {
                        result = &mut start => { result?; break; }
                        Some(event) = rx.recv() => pending.push(event),
                    }
                }
            }
            stored.enabled = true;
            if let Err(error) = self.store.put("plugin_instances", &instance.id, &stored) {
                plugin.stop_instance(&instance.id).await.with_context(|| {
                    format!("enabled state write failed: {error}; instance cleanup also failed")
                })?;
                return Err(error);
            }
            let emitter = self.emitter.clone();
            tokio::spawn(async move {
                for event in pending {
                    if emitter.emit(event).await.is_err() {
                        return;
                    }
                }
                while let Some(event) = rx.recv().await {
                    if emitter.emit(event).await.is_err() {
                        break;
                    }
                }
            });
        }
        self.store
            .secrets(&schema, &mut instance.config, "redact")?;
        Ok(instance)
    }
    pub async fn delete_instance(&self, id: &str) -> Result<()> {
        let _guard = self.instances_lock.write().await;
        let instance = self.instance_plain(id)?;
        if instance.enabled {
            self.plugin(&instance.plugin_id)?.stop_instance(id).await?;
        }
        self.store.delete("plugin_instances", id)
    }
    pub async fn toggle_instance(&self, id: &str) -> Result<Instance> {
        let _guard = self.instances_lock.write().await;
        let mut instance = self.instance_plain(id)?;
        instance.enabled = !instance.enabled;
        self.save_instance_locked(instance, false).await
    }
    pub async fn options(&self, id: &str, source: &str, state: Value) -> Result<Vec<SelectOption>> {
        let _guard = self.instances_lock.read().await;
        let instance = self.instance_plain(id)?;
        ensure!(instance.enabled, "instance disabled");
        self.plugin(&instance.plugin_id)?
            .resolve_options(id, source, state)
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
