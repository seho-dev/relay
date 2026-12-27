use crate::{cli, PromptParams, PromptReply};
use anyhow::{anyhow, bail, ensure, Context, Result};
use relay_sdk::UncertainExecution;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::{sleep_until, timeout_at, Instant},
};

const MAX_STREAM_BYTES: u64 = 16 * 1024;
const RECEIPT_LABEL: &str = "backgrounded · ";
const POLL_INTERVAL: Duration = Duration::from_millis(250);

pub(super) async fn prompt(
    mut command: Command,
    budget: Duration,
    workspace: Option<&str>,
    params: PromptParams,
) -> Result<PromptReply> {
    let workspace = workspace.context(
        "Claude Code Prompt requires workspaceDir; select a project already trusted in Claude Code",
    )?;
    let deadline = cli::deadline(budget, "Claude Code")?;
    command.current_dir(workspace);
    let project = config_dir(&command, deadline)
        .await?
        .join("projects")
        .join(project_key(workspace));

    let remaining = deadline.saturating_duration_since(Instant::now());
    let cutoff = deadline - (remaining / 4).min(Duration::from_secs(1));
    let receipt = submit(command_like(&command), cutoff, workspace, &params, true).await?;
    let mut session = None;
    let result = timeout_at(
        cutoff,
        wait_for_reply(&command, cutoff, &project, workspace, &receipt, &mut session),
    )
    .await
    .unwrap_or_else(|_| Err(unknown("timed out waiting for the background prompt")));
    if let Some(id) = session {
        let mut stop = command_like(&command);
        stop.args(["stop", &id]);
        let _ = cli::run(stop, deadline, "Claude Code").await;
    }
    result
}

pub(super) async fn dispatch(
    command: Command,
    budget: Duration,
    workspace: &str,
    params: PromptParams,
) -> Result<Value> {
    let deadline = cli::deadline(budget, "Claude Code")?;
    let session_id = submit(command, deadline, workspace, &params, false).await?;
    Ok(json!({
        "tool": "claude-code",
        "workspaceDir": workspace,
        "sessionId": session_id,
        "status": "dispatched",
    }))
}

fn project_key(workspace: &str) -> String {
    workspace
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect()
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn guard(command: &mut Command) {
    // The supervisor may have started with a different environment; pass the worker settings explicitly.
    let worker_env = [
        ("CLAUDE_CODE_DISABLE_ADVISOR_TOOL", "1"),
        ("CLAUDE_CODE_DISABLE_FILE_MENTIONS", "1"),
    ];
    let settings = json!({
        "disableAllHooks": true,
        "enableArtifact": false,
        "disableClaudeAiConnectors": true,
        "includeGitInstructions": false,
        "env": worker_env.into_iter().collect::<BTreeMap<_, _>>(),
    });
    command
        .args([
            "--setting-sources",
            "user",
            "--safe-mode",
            "--disable-slash-commands",
            "--no-chrome",
            "--tools",
            "",
            "--disallowedTools",
            "*",
            "mcp__*",
            "--strict-mcp-config",
            "--mcp-config",
            r#"{"mcpServers":{}}"#,
            "--settings",
        ])
        .arg(settings.to_string())
        .env_remove("CLAUDE_CODE_SIMPLE")
        .envs(worker_env);
}

fn command_like(command: &Command) -> Command {
    let command = command.as_std();
    let mut probe = Command::new(command.get_program());
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => probe.env(key, value),
            None => probe.env_remove(key),
        };
    }
    if let Some(cwd) = command.get_current_dir() {
        probe.current_dir(cwd);
    }
    probe.env_remove("FORCE_COLOR").env("NO_COLOR", "1");
    probe
}

async fn config_dir(command: &Command, deadline: Instant) -> Result<PathBuf> {
    let mut auth = command_like(command);
    auth.args(["auth", "status"]);
    let output = cli::run(auth, deadline, "Claude Code").await?;
    let error = || anyhow!("Claude Code Prompt could not confirm its configuration directory");
    let reported: Value = serde_json::from_slice(&output.stdout).map_err(|_| error())?;
    let config = reported["configDirectory"]
        .as_str()
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(error)?;
    timeout_at(deadline, tokio::fs::canonicalize(config))
        .await
        .map_err(|_| error())?
        .map_err(|_| error())
}

async fn wait_for_reply(
    command: &Command,
    deadline: Instant,
    project: &Path,
    workspace: &str,
    receipt: &str,
    session: &mut Option<String>,
) -> Result<PromptReply> {
    loop {
        let mut list = command_like(command);
        list.args(["agents", "--json", "--all", "--cwd", workspace]);
        let output = cli::run(list, deadline, "Claude Code")
            .await
            .map_err(|_| unknown("could not read background session state"))?;
        ensure!(
            output.status.success(),
            unknown("could not read background session state")
        );
        let rows: Vec<Value> = serde_json::from_slice(&output.stdout)
            .map_err(|_| unknown("returned invalid background session state"))?;
        if let Some(row) = rows
            .into_iter()
            .find(|row| row["id"].as_str() == Some(receipt))
        {
            if let Some(id) = row["sessionId"].as_str() {
                ensure!(
                    safe_id(id),
                    unknown("reported an invalid background session identity")
                );
                session.get_or_insert_with(|| id.to_owned());
            }
            let session_done = match row["state"].as_str() {
                Some("failed" | "stopped") => {
                    bail!("Claude Code background prompt failed or stopped")
                }
                Some("blocked") => bail!("Claude Code background prompt requires input"),
                Some("done") => true,
                _ => false,
            };
            if let Some(id) = session.as_deref() {
                let path = project.join(format!("{id}.jsonl"));
                match tokio::fs::read(&path).await {
                    Ok(bytes) => {
                        if let Some(reply) = parse_transcript(&bytes, session_done)? {
                            return Ok(reply);
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(_) => return Err(unknown("could not read background prompt transcript")),
                }
            }
        }
        sleep_until((Instant::now() + POLL_INTERVAL).min(deadline)).await;
    }
}

fn parse_transcript(bytes: &[u8], session_done: bool) -> Result<Option<PromptReply>> {
    if !bytes.ends_with(b"\n") {
        return Ok(None);
    }
    let mut text = String::new();
    let mut model = None;
    let mut end_turn = false;
    let mut turn_done = false;

    for line in bytes.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()) {
        let Ok(row) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        match row["type"].as_str() {
            Some("assistant") => {
                if row["isApiErrorMessage"] == true {
                    bail!("Claude Code reported a failed prompt");
                }
                let message = &row["message"];
                if let Some(reported) = message["model"]
                    .as_str()
                    .filter(|id| !id.is_empty() && *id != "<synthetic>")
                {
                    model = Some(reported.to_owned());
                }
                if let Some(content) = message["content"].as_array() {
                    for block in content {
                        if block["type"] == "text" {
                            if let Some(part) = block["text"].as_str() {
                                text.push_str(part);
                            }
                        }
                    }
                }
                match message["stop_reason"].as_str() {
                    Some("end_turn") => end_turn = true,
                    Some(_) => bail!("Claude Code did not finish the prompt with end_turn"),
                    None => {}
                }
            }
            Some("system") if row["subtype"] == "turn_duration" => {
                turn_done = true;
            }
            _ => {}
        }
    }

    if !end_turn || !(turn_done || session_done) {
        return Ok(None);
    }
    ensure!(
        !text.trim().is_empty(),
        "Claude Code returned no text reply"
    );
    Ok(Some(PromptReply {
        text,
        model,
        provider: None,
        stop_reason: Some("end_turn"),
    }))
}

async fn submit(
    mut command: Command,
    deadline: Instant,
    workspace: &str,
    params: &PromptParams,
    guarded: bool,
) -> Result<String> {
    command.arg("--bg");
    if guarded {
        guard(&mut command);
    }
    if let Some(model) = params.model.as_deref() {
        command.args(["--model", model]);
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
        .map_err(|_| anyhow!("could not start Claude Code background launcher"))?;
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
                if line == "Workspace not trusted" || line.starts_with("Workspace not trusted.") {
                    bail!("Claude Code workspace not trusted; open `claude` in the workspace and accept its trust prompt");
                }
                if line == "error: unknown option '--bg'" {
                    bail!("installed Claude Code does not support `--bg`; use a version with background sessions");
                }
            }
        }
        return Err(unknown("launcher did not exit successfully"));
    }

    receipt_id(lines)
        .map(str::to_owned)
        .ok_or_else(|| unknown("invalid background receipt"))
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
    let id = lines
        .filter_map(|line| line.strip_prefix(RECEIPT_LABEL))
        .next()?
        .split('·')
        .next()?
        .trim();
    safe_id(id).then_some(id)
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
    fn extracts_receipt_id_from_label() {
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
    }

    #[test]
    fn parses_completed_transcript_and_ignores_extra_entries() {
        let assistant = json!({
            "type": "assistant",
            "message": {
                "model": "claude-fixture",
                "content": [{"type": "thinking", "text": "hmm"}, {"type": "text", "text": "answer"}],
                "stop_reason": "end_turn",
            }
        });
        let end = json!({"type": "system", "subtype": "turn_duration"});
        let partial = format!("{{\"type\":\"custom\"}}\n{assistant}\n");
        assert!(parse_transcript(partial.as_bytes(), false).unwrap().is_none());
        let done_by_state = parse_transcript(partial.as_bytes(), true).unwrap().unwrap();
        assert_eq!(done_by_state.text, "answer");
        assert_eq!(done_by_state.model.as_deref(), Some("claude-fixture"));

        let complete = format!("{partial}{end}\n");
        assert_eq!(
            parse_transcript(complete.as_bytes(), false).unwrap().unwrap().text,
            "answer"
        );

        let mut truncated = assistant;
        truncated["message"]["stop_reason"] = json!("max_tokens");
        let failed = format!("{truncated}\n{end}\n");
        assert!(parse_transcript(failed.as_bytes(), true).is_err());
    }
}
