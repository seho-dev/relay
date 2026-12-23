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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn cancellation_keeps_operation_tracked_until_completion() {
        let operations = Arc::new(Operations::default());
        let (started_tx, started_rx) = oneshot::channel();
        let (finish_tx, finish_rx) = oneshot::channel();
        let (completed_tx, completed_rx) = oneshot::channel();
        let running = operations.clone();
        let waiter = tokio::spawn(async move {
            running
                .run(async move {
                    started_tx.send(()).unwrap();
                    finish_rx.await?;
                    completed_tx.send(()).unwrap();
                    Ok(())
                })
                .await
        });
        started_rx.await.unwrap();
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        operations.close();
        let drain = operations.drain();
        tokio::pin!(drain);
        assert!(futures_util::poll!(&mut drain).is_pending());
        assert!(operations.run(async { Ok(()) }).await.is_err());
        finish_tx.send(()).unwrap();
        drain.await;
        completed_rx.await.unwrap();
        assert!(operations.run(async { Ok(()) }).await.is_err());
    }
}
