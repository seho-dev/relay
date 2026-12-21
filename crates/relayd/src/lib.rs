mod engine;
pub mod model;
mod registry;
mod store;
pub mod template;
pub mod web;
mod workflow;

use anyhow::Result;
use model::{Event, Instance};
use relay_sdk::{RelayPlugin, TriggerEmitter, TriggerEvent};
use std::{collections::HashMap, path::Path, sync::Arc};
use store::Store;
use tokio::sync::{broadcast, mpsc, Mutex, RwLock};

pub type Registry = HashMap<String, Arc<dyn RelayPlugin>>;

pub struct Kernel {
    store: Store,
    pub registry: Registry,
    emitter: TriggerEmitter,
    pub events: broadcast::Sender<Event>,
    instances_lock: RwLock<()>,
    runs: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Kernel {
    pub async fn open(path: impl AsRef<Path>, registry: Registry) -> Result<Arc<Self>> {
        let (tx, mut rx) = mpsc::channel::<TriggerEvent>(128);
        let (events, _) = broadcast::channel(256);
        let kernel = Arc::new(Self {
            store: Store::open(path.as_ref())?,
            registry,
            emitter: TriggerEmitter(tx),
            events,
            instances_lock: RwLock::new(()),
            runs: Mutex::new(HashMap::new()),
        });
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
        for instance in kernel.store.list::<Instance>("plugin_instances")? {
            if instance.enabled {
                let instance = kernel.instance_plain(&instance.id)?;
                kernel
                    .plugin(&instance.plugin_id)?
                    .start_instance(&instance.id, instance.config, kernel.emitter.clone())
                    .await?;
            }
        }
        Ok(kernel)
    }
}
