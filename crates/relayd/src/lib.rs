mod engine;
mod install_archive;
mod installations;
mod instances;
pub mod model;
mod operations;
mod plugins;
pub mod process;
mod proxy;
mod settings;
mod store;
pub mod template;
pub mod web;
mod workflow;

use anyhow::Result;
use model::{Event, Instance};
use relay_sdk::TriggerEvent;
use std::{collections::HashMap, path::Path, sync::Arc};
use store::Store;
use tokio::sync::{broadcast, mpsc, Mutex, RwLock, Semaphore};

pub struct Kernel {
    store: Store,
    installations: installations::Installations,
    plugin_upload: Arc<Semaphore>,
    plugins: HashMap<String, Arc<process::PluginClient>>,
    plugin_failures: HashMap<String, model::PluginState>,
    instance_status: std::sync::Mutex<HashMap<String, model::InstanceState>>,
    pub events: broadcast::Sender<Event>,
    instances_lock: RwLock<()>,
    operations: operations::Operations,
    runs: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    settings: settings::SettingsStore,
}

impl Kernel {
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
        let settings = settings::SettingsStore::open(path.as_ref())?;
        let data = settings.directory();
        let store = Store::open(data)?;
        let startup_proxy = settings.snapshot().proxy;
        let cache = data.join("manifests");
        let (installations, directories) =
            installations::Installations::open(plugins.as_ref(), &cache)?;
        let instances = store.list::<Instance>("plugin_instances")?;
        Self::recover_runs(&store)?;
        let (tx, mut rx) = mpsc::channel::<TriggerEvent>(128);
        let (events, _) = broadcast::channel(256);
        let (plugins, plugin_failures) =
            process::discover(directories, &cache, tx, events.clone(), &startup_proxy).await?;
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
