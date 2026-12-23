use crate::{
    installations::InstallationIssue,
    model::{Instance, PluginInstallation, PluginState, PluginStatus},
    process::PluginClient,
    Kernel,
};
use anyhow::{Context, Result};
use relay_sdk::PluginManifest;
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;

impl Kernel {
    pub(super) fn plugin(&self, id: &str) -> Result<&Arc<PluginClient>> {
        self.plugins.get(id).context("unknown plugin")
    }

    pub fn plugins(&self) -> Vec<PluginManifest> {
        self.plugins.values().map(|p| p.describe()).collect()
    }

    pub fn plugin_states(&self) -> Vec<PluginState> {
        let mut states = self.plugin_failures.clone();
        for (id, plugin) in &self.plugins {
            states.entry(id.clone()).or_insert_with(|| plugin.state());
        }
        let mut states: Vec<_> = states.into_values().collect();
        states.sort_by(|a, b| a.plugin_id.cmp(&b.plugin_id));
        states
    }

    pub(crate) fn plugin_installations(&self) -> Result<Vec<PluginInstallation>> {
        self.installations.list()
    }

    pub(crate) async fn install_plugin(
        self: &Arc<Self>,
        bytes: impl AsRef<[u8]> + Send + 'static,
        upload: OwnedSemaphorePermit,
    ) -> Result<PluginInstallation> {
        let kernel = self.clone();
        self.operations
            .run(async move {
                let _upload = upload;
                let installer = kernel.clone();
                let (id, stage) = tokio::task::spawn_blocking(move || {
                    installer.installations.stage(bytes.as_ref())
                })
                .await??;
                let _guard = kernel.instances_lock.write().await;
                if kernel.plugins.iter().any(|(known_id, client)| {
                    known_id.eq_ignore_ascii_case(&id) && client.status() == PluginStatus::Ready
                }) {
                    return Err(InstallationIssue::Conflict(format!(
                        "plugin {id} is already running"
                    ))
                    .into());
                }
                kernel.installations.commit(&id, stage)
            })
            .await
    }

    pub(crate) async fn uninstall_plugin(
        self: &Arc<Self>,
        id: String,
    ) -> Result<PluginInstallation> {
        let kernel = self.clone();
        self.operations
            .run(async move {
                let _guard = kernel.instances_lock.write().await;
                if !kernel.installations.contains(&id)? {
                    return Err(InstallationIssue::NotFound.into());
                }
                if kernel
                    .store
                    .list::<Instance>("plugin_instances")?
                    .iter()
                    .any(|instance| instance.plugin_id == id)
                {
                    return Err(InstallationIssue::Conflict(format!(
                        "plugin {id} still has instances"
                    ))
                    .into());
                }
                kernel.installations.schedule_remove(&id)
            })
            .await
    }
}
