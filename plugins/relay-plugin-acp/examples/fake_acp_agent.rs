//! Fake local ACP agent for the ACP plugin integration test.
//!
//! Speaks newline-delimited JSON-RPC 2.0 over stdio like a real ACP agent.
//! The impersonated tool comes from `argv[0]` (ignoring a `custom-` prefix and
//! any `:` suffix), so one binary serves as
//! `opencode` (provider/model IDs), `claude-agent-acp` (`session/options`) and
//! `codex-acp`. Every received request and the verdict of the permission
//! request are appended to the file in `RELAY_ACP_FAKE_LOG`, one JSON object
//! per line.

use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

/// Models per impersonated tool as `(id, label)`.
fn catalog(tool: &str) -> Vec<(&'static str, &'static str)> {
    match tool {
        "opencode" => vec![
            ("anthropic/claude-sonnet-4", "Claude Sonnet 4"),
            ("openai/gpt-5", "GPT-5"),
            ("opencode/grok-code", "Grok Code"),
        ],
        "claude-agent-acp" => vec![
            ("claude-sonnet-4-5", "Claude Sonnet 4.5"),
            ("claude-opus-4-1", "Claude Opus 4.1"),
        ],
        _ => vec![("gpt-5-codex", "GPT-5 Codex"), ("gpt-5-mini", "GPT-5 mini")],
    }
}

fn model_option(models: &[(&str, &str)], current: &str) -> Value {
    json!({
        "id": "model",
        "name": "Model",
        "category": "model",
        "type": "select",
        "currentValue": current,
        "options": models.iter().map(|(id, name)| json!({"value": id, "name": name})).collect::<Vec<_>>(),
    })
}

fn next(reader: &mut impl BufRead) -> Option<Value> {
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return None,
            Ok(_) => {}
        }
        if let Ok(value) = serde_json::from_str(line.trim()) {
            return Some(value);
        }
    }
}

/// The verdict of the client's answer to a permission request.
fn verdict(answer: &Value) -> &'static str {
    let outcome = &answer["result"]["outcome"];
    match outcome["outcome"].as_str() {
        Some("cancelled") => "cancelled",
        Some("selected") if outcome["optionId"] == "reject" => "rejected",
        _ => "unexpected",
    }
}

fn record(log: &mut Option<std::fs::File>, entry: &Value) {
    if let Some(file) = log {
        let _ = writeln!(file, "{entry}");
        let _ = file.flush();
    }
}

fn send(out: &mut impl Write, frame: &Value) {
    let _ = writeln!(out, "{frame}");
    let _ = out.flush();
}

fn open_log() -> Result<Option<std::fs::File>> {
    Ok(match std::env::var_os("RELAY_ACP_FAKE_LOG") {
        Some(path) => Some(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?,
        ),
        None => None,
    })
}

/// The impersonated tool comes from `argv[0]`; a `custom-` prefix and any `:`
/// suffix are ignored so fixtures can use non-default executable names.
fn tool_from_arg0(arg0: &str) -> String {
    let name = Path::new(arg0)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = name.split(':').next().unwrap_or(&name);
    name.strip_prefix("custom-").unwrap_or(name).to_string()
}

fn main() -> Result<()> {
    let mut raw = std::env::args();
    let tool = raw
        .next()
        .map(|arg| tool_from_arg0(&arg))
        .unwrap_or_default();
    let args: Vec<String> = raw.collect();
    if tool == "opencode"
        && args
            .iter()
            .map(String::as_str)
            .eq(["debug", "paths", "state"])
    {
        let log = std::env::var_os("RELAY_ACP_FAKE_LOG").expect("fixture log path");
        record(
            &mut open_log()?,
            &json!({"path": std::env::var("PATH").ok()}),
        );
        println!("{}", Path::new(&log).parent().unwrap().display());
        return Ok(());
    }
    if tool == "claude" && args.first().map(String::as_str) == Some("--bg") {
        let mut log = open_log()?;
        record(
            &mut log,
            &json!({
                "cli": "claude",
                "args": args,
                "cwd": std::env::current_dir()?.display().to_string(),
                "path": std::env::var("PATH").ok(),
            }),
        );
        println!("backgrounded · 7c5dcf5d");
        return Ok(());
    }
    let models = catalog(&tool);
    let session = format!("session-{tool}");
    let mut current = models[0].0.to_string();
    let mut log = open_log()?;
    record(
        &mut log,
        &json!({
            "env": {
                "PATH": std::env::var("PATH").ok(),
                "CODEX_CONFIG": std::env::var("CODEX_CONFIG").ok(),
                "OPENCODE_DISABLE_CLAUDE_CODE": std::env::var("OPENCODE_DISABLE_CLAUDE_CODE").ok(),
            }
        }),
    );

    let mut reader = BufReader::new(std::io::stdin().lock());
    let mut out = std::io::stdout();
    while let Some(message) = next(&mut reader) {
        // Answers to the agent's own request carry no method.
        let Some(method) = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        record(&mut log, &json!({"method": method, "params": params}));
        match method.as_str() {
            "initialize" => {
                // The Claude adapter advertises `session/options`.
                let capabilities = if tool == "claude-agent-acp" {
                    json!({"sessionCapabilities": {"options": {}}})
                } else {
                    json!({})
                };
                let result = json!({"protocolVersion": 1, "agentCapabilities": capabilities, "authMethods": []});
                respond(&mut out, id, result);
            }
            "session/new" => {
                let result = json!({"sessionId": session, "configOptions": [model_option(&models, &current)]});
                respond(&mut out, id, result);
            }
            "session/options" => {
                respond(
                    &mut out,
                    id,
                    json!({"configOptions": [model_option(&models, &current)]}),
                );
            }
            "session/set_config_option" => {
                current = params
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                respond(
                    &mut out,
                    id,
                    json!({"configOptions": [model_option(&models, &current)]}),
                );
            }
            "session/prompt" => {
                // A prompt the agent never answers.
                if params["prompt"][0]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("hang"))
                {
                    std::thread::sleep(std::time::Duration::from_secs(30));
                    continue;
                }
                // Ask for permission and wait for the answer before replying.
                let permission = json!({
                    "sessionId": session,
                    "toolCall": {"toolCallId": "call-1", "title": "read notes.md"},
                    "options": [
                        {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "reject", "name": "Reject", "kind": "reject_once"},
                    ],
                });
                let request = json!({"jsonrpc": "2.0", "id": 9001, "method": "session/request_permission", "params": permission});
                send(&mut out, &request);
                let answer = next(&mut reader).unwrap_or(Value::Null);
                let verdict = verdict(&answer);
                record(&mut log, &json!({"permission": verdict}));
                if verdict == "unexpected" {
                    let error = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "permission was not rejected"}});
                    send(&mut out, &error);
                    continue;
                }
                // Stream reasoning, a tool call and the reply text.
                for update in [
                    json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "internal reasoning"}}),
                    json!({"sessionUpdate": "tool_call", "toolCallId": "call-1", "title": "read notes.md", "kind": "read", "status": "completed"}),
                    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Hello "}}),
                    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "world"}}),
                ] {
                    let update = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": update}});
                    send(&mut out, &update);
                }
                respond(&mut out, id, json!({"stopReason": "end_turn"}));
            }
            _ => respond(&mut out, id, json!({})),
        }
    }
    Ok(())
}

fn respond(out: &mut impl Write, id: Value, result: Value) {
    send(out, &json!({"jsonrpc": "2.0", "id": id, "result": result}));
}
