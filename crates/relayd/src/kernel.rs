use crate::{
    auth,
    config::{AppliedStartupConfig, ConfigView, RuntimeConfig, Settings, SettingsStore},
    installations,
    model::{self, Event, Instance},
    operations, process,
    store::Store,
    web_bundle::WebUi,
};
use anyhow::{Context, Result};
use relay_sdk::TriggerEvent;
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{broadcast, mpsc, Mutex, RwLock, Semaphore};

const MAX_WS_CONNECTIONS: usize = 64;

fn default_web_dir() -> Result<PathBuf> {
    Ok(std::env::current_exe()
        .context("locate relayd executable")?
        .parent()
        .context("relayd executable has no parent directory")?
        .join("web"))
}

pub struct Kernel {
    pub(super) store: Store,
    pub(super) installations: installations::Installations,
    pub(super) plugin_upload: Arc<Semaphore>,
    pub(super) plugins: HashMap<String, Arc<process::PluginClient>>,
    pub(super) plugin_failures: HashMap<String, model::PluginState>,
    pub(super) instance_status: std::sync::Mutex<HashMap<String, model::InstanceState>>,
    pub events: broadcast::Sender<Event>,
    pub(super) instances_lock: RwLock<()>,
    pub(super) operations: operations::Operations,
    pub(super) runs: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pub(super) settings: SettingsStore,
    pub(super) auth: Arc<auth::AuthState>,
    pub(super) ws_slots: Arc<Semaphore>,
    pub(super) startup: AppliedStartupConfig,
    pub(super) web_ui: WebUi,
}

impl Kernel {
    pub fn effective_listen_addr(&self) -> SocketAddr {
        self.startup.listen_addr
    }

    /// Best-effort setup of the optional Web UI, run alongside the HTTP server.
    pub async fn prepare_web_ui(self: Arc<Self>) {
        if self.startup.web_enabled {
            self.web_ui.install_if_missing(self.clone()).await;
        }
    }

    pub(super) fn config_view(&self) -> ConfigView {
        self.config_view_for(self.settings.snapshot())
    }

    pub(super) fn config_view_for(&self, saved: Settings) -> ConfigView {
        let dir_ready = self
            .web_ui
            .site()
            .is_some_and(|site| site.join("index.html").is_file());
        self.startup.view(saved, self.auth.is_required(), dir_ready)
    }

    pub async fn shutdown(&self) {
        self.operations.close();
        for plugin in self.plugins.values() {
            plugin.shutdown();
        }
        for plugin in self.plugins.values() {
            plugin.wait_stopped().await;
        }
        self.operations.drain().await;
    }

    pub async fn open(path: impl AsRef<Path>, plugins: impl AsRef<Path>) -> Result<Arc<Self>> {
        Self::open_with_config(path, plugins, RuntimeConfig::default()).await
    }

    pub async fn open_with_config(
        path: impl AsRef<Path>,
        plugins: impl AsRef<Path>,
        config: RuntimeConfig,
    ) -> Result<Arc<Self>> {
        let (settings, startup, credential) = config.load(path.as_ref()).await?;
        let data = settings.directory();
        let legacy_web_dir = if startup.web_dir_override.is_none() {
            default_web_dir()?
        } else {
            PathBuf::new()
        };
        let web_ui = WebUi::open(startup.web_dir_override.clone(), legacy_web_dir, data);

        let store = Store::open(data)?;
        let auth = Arc::new(auth::AuthState::open(
            store.secret_key(),
            credential,
            startup.trust_proxy,
            data,
        )?);
        let cache = data.join("manifests");
        let (installations, directories) =
            installations::Installations::open(plugins.as_ref(), &cache)?;
        let instances = store.list::<Instance>("plugin_instances")?;
        Self::recover_runs(&store)?;
        let (tx, mut rx) = mpsc::channel::<TriggerEvent>(128);
        let (events, _) = broadcast::channel(256);
        let (plugins, plugin_failures) =
            process::discover(directories, &cache, tx, events.clone(), &startup.proxy).await?;
        let kernel = Arc::new(Self {
            store,
            installations,
            plugin_upload: Arc::new(Semaphore::new(1)),
            plugins,
            plugin_failures,
            instance_status: std::sync::Mutex::new(HashMap::new()),
            events,
            instances_lock: RwLock::new(()),
            operations: operations::Operations::default(),
            runs: Mutex::new(HashMap::new()),
            settings,
            auth,
            ws_slots: Arc::new(Semaphore::new(MAX_WS_CONNECTIONS)),
            startup,
            web_ui,
        });
        for instance in instances {
            if instance.enabled {
                let result = async {
                    let instance = kernel.instance_plain(&instance.id)?;
                    kernel
                        .plugin(&instance.plugin_id)?
                        .start_instance(&instance.id, instance.config, instance.timeout_seconds)
                        .await
                }
                .await;
                kernel.record_instance_state(&instance, &result);
                if let Err(error) = result {
                    eprintln!("instance {}: {error:#}", instance.id);
                }
            }
        }
        let weak = Arc::downgrade(&kernel);
        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                let Some(kernel) = weak.upgrade() else {
                    break;
                };
                if let Err(error) = kernel.dispatch(event).await {
                    eprintln!("trigger: {error:#}");
                }
            }
        });
        Ok(kernel)
    }

    fn recover_runs(store: &Store) -> Result<()> {
        for mut run in store.list::<model::Run>("runs")? {
            let mut interrupted = false;
            for step in &mut run.steps {
                if step.status == model::StepStatus::Running {
                    step.status = model::StepStatus::Unknown;
                    step.error =
                        Some("host interrupted after dispatch; do not retry automatically".into());
                    interrupted = true;
                }
            }
            for action in &mut run.quick_actions {
                if action.status == model::QuickActionStatus::Running {
                    action.status = model::QuickActionStatus::Unknown;
                    action.error = Some("host interrupted after dispatch".into());
                    interrupted = true;
                }
            }
            if run.status == model::RunStatus::Running {
                run.status = model::RunStatus::Unknown;
                run.error = Some("host interrupted".into());
                interrupted = true;
            }
            if interrupted {
                store.put("runs", &run.id, &run)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn config_view_uses_next_start_listen_policy() {
        for (listen, requires_auth) in [
            (None, None),
            (Some("[::1]:3001"), Some(false)),
            (Some("[::]:3001"), Some(true)),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let data = directory.path();
            let config = RuntimeConfig {
                listen_override: listen.map(str::to_owned),
                auth_token_override: Some("fixture-token".into()),
                ..RuntimeConfig::default()
            };
            assert!(!format!("{config:?}").contains("fixture-token"));
            let kernel = Kernel::open_with_config(data, data.join("plugins"), config)
                .await
                .unwrap();
            assert_eq!(kernel.startup.listen_override_requires_auth, requires_auth);
            let view = kernel.config_view();
            assert_eq!(view.network.managed_by_env, listen.is_some());
            assert_eq!(view.network.requires_auth, requires_auth.unwrap_or(false));
            assert!(view.auth.auth_required);

            let mut saved = kernel.settings.snapshot();
            saved.network.allow_lan = true;
            let next = kernel.config_view_for(saved);
            assert_eq!(next.network.requires_auth, requires_auth.unwrap_or(true));
            assert_eq!(next.network.effective_listen, view.network.effective_listen);
            kernel.shutdown().await;
        }
    }

    #[tokio::test]
    async fn blank_auth_tokens_fail_before_initialization() {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("data");
        for token in ["", " \t\r\n"] {
            let config = RuntimeConfig {
                auth_token_override: Some(token.into()),
                ..RuntimeConfig::default()
            };
            let error = Kernel::open_with_config(&data, data.join("plugins"), config)
                .await
                .err()
                .unwrap();
            assert_eq!(error.to_string(), "Authentication token must not be empty");
            assert!(!data.exists());
        }
    }
}
