use anyhow::{anyhow, ensure, Result};
use std::{
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{timeout_at, Instant},
};

pub(super) const HOST_HEADROOM: Duration = Duration::from_millis(250);
const MAX_STDOUT: u64 = 1024 * 1024;

pub(super) fn deadline(budget: Duration, tool: &str) -> Result<Instant> {
    Instant::now()
        .checked_add(budget.saturating_sub(HOST_HEADROOM))
        .ok_or_else(|| anyhow!("invalid {tool} timeout"))
}

pub(super) async fn run(
    mut command: Command,
    deadline: Instant,
    tool: &'static str,
) -> Result<Output> {
    ensure!(
        Instant::now() < deadline,
        "{tool} deadline elapsed before launch"
    );
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| anyhow!("could not start {tool}"))?;
    let stdout = child.stdout.take();

    timeout_at(deadline, async {
        let (status, stdout) = tokio::try_join!(
            async { child.wait().await.map_err(|_| "could not be waited on") },
            async {
                let mut bytes = Vec::new();
                stdout
                    .ok_or("stdout unavailable")?
                    .take(MAX_STDOUT + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .map_err(|_| "stdout could not be read")?;
                if bytes.len() as u64 > MAX_STDOUT {
                    return Err("stdout exceeds 1 MiB");
                }
                Ok(bytes)
            }
        )?;
        Ok(Output {
            status,
            stdout,
            stderr: Vec::new(),
        })
    })
    .await
    .unwrap_or(Err("timed out"))
    .map_err(|reason| anyhow!("{tool} {reason}"))
}
