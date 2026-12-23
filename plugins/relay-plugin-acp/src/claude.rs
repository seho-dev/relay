use crate::PromptParams;
use anyhow::{bail, ensure, Context, Result};
use relay_sdk::UncertainExecution;
use serde_json::{json, Value};
use std::{io, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::{timeout_at, Instant},
};

const HOST_HEADROOM: Duration = Duration::from_millis(250);
const MAX_STREAM_BYTES: u64 = 16 * 1024;
const RECEIPT_LABEL: &str = "backgrounded · ";

pub(super) async fn dispatch(
    executable: &Path,
    budget: Duration,
    workspace: &str,
    params: PromptParams,
) -> Result<Value> {
    let deadline = Instant::now()
        .checked_add(budget.saturating_sub(HOST_HEADROOM))
        .context("invalid Claude Code timeout")?;
    let mut command = Command::new(executable);
    command.arg("--bg");
    if let Some(model) = params.model {
        ensure!(
            !model.trim_start().starts_with('-'),
            "invalid Claude Code model ID"
        );
        command.args(["--model", &model]);
    }
    command
        .args(["--", &params.prompt])
        .current_dir(workspace)
        .env_remove("FORCE_COLOR")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    ensure!(
        Instant::now() < deadline,
        "Claude Code deadline elapsed before launch"
    );
    let mut child = command
        .spawn()
        .context("start Claude Code background launcher")?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| unknown("launcher output unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| unknown("launcher output unavailable"))?;
    let (status, stdout, stderr) = timeout_at(deadline, async {
        tokio::try_join!(child.wait(), bounded_output(stdout), bounded_output(stderr))
    })
    .await
    .map_err(|_| unknown("launcher timed out"))?
    .map_err(|_| unknown("launcher output unavailable or too large"))?;

    let lines = stdout.lines().chain(stderr.lines()).map(str::trim);
    if !status.success() {
        if !lines.clone().any(|line| line.starts_with(RECEIPT_LABEL)) {
            for line in lines {
                if line == "Workspace not trusted"
                    || line == "Workspace not trusted."
                    || line.starts_with("Workspace not trusted. Run `claude` in ")
                {
                    bail!("Claude Code workspace not trusted; open `claude` in the workspace and accept its trust prompt");
                }
                if line == "error: unknown option '--bg'" {
                    bail!("installed Claude Code does not support `--bg`; use a version with background sessions");
                }
            }
        }
        return Err(unknown("launcher did not exit successfully"));
    }

    let session_id = receipt_id(lines).ok_or_else(|| unknown("invalid background receipt"))?;
    Ok(
        json!({"tool":"claude-code","workspaceDir":workspace,"sessionId":session_id,"status":"dispatched"}),
    )
}

async fn bounded_output(stream: impl AsyncRead + Unpin) -> io::Result<String> {
    let mut bytes = Vec::new();
    stream
        .take(MAX_STREAM_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_STREAM_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "output too large",
        ));
    }
    String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn receipt_id<'a>(lines: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut receipts = lines.filter_map(|line| line.strip_prefix(RECEIPT_LABEL));
    let id = receipts.next()?.split('·').next()?.trim();
    (receipts.next().is_none() && id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(id)
}

fn unknown(reason: &str) -> anyhow::Error {
    UncertainExecution(format!(
        "Claude Code {reason}; check `claude agents`; do not retry automatically"
    ))
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_one_labelled_safe_receipt() {
        assert_eq!(
            receipt_id("Starting background service…\nbackgrounded · 7c5dcf5d · task\n  claude attach 7c5dcf5d".lines()),
            Some("7c5dcf5d")
        );
        assert_eq!(
            receipt_id("backgrounded · 7c5dcf5d".lines()),
            Some("7c5dcf5d")
        );
        assert_eq!(
            receipt_id("hint: backgrounded · 7c5dcf5d\nclaude attach 7c5dcf5d".lines()),
            None
        );
        assert_eq!(receipt_id("backgrounded · ../badid".lines()), None);
        assert_eq!(
            receipt_id("backgrounded · 7c5dcf5d\nbackgrounded · 00000000".lines()),
            None
        );
    }
}
