use anyhow::{ensure, Context, Result};
use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::sync::RwLock;

#[derive(Default)]
pub(super) struct Operations {
    closed: AtomicBool,
    active: Arc<RwLock<()>>,
}

impl Operations {
    pub(super) async fn run<T: Send + 'static>(
        &self,
        operation: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        let guard = self
            .active
            .clone()
            .try_read_owned()
            .context("kernel is shutting down")?;
        // Admission linearizes here; close/drain cannot miss an admitted guard.
        ensure!(
            !self.closed.load(Ordering::SeqCst),
            "kernel is shutting down"
        );
        tokio::spawn(async move {
            let _guard = guard;
            operation.await
        })
        .await
        .context("managed operation panicked")?
    }

    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    pub(super) async fn drain(&self) {
        let _guard = self.active.write().await;
    }
}
