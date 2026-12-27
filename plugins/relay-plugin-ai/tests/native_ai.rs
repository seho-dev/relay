//! Native AI plugin integration tests: the real plugin binary over the Relay
//! wire protocol, driving local script fixtures and native service stubs.
//!
//! The plugin has an empty inherited PATH; instance config locates fixtures.

use futures_util::{SinkExt, StreamExt};
use relay_sdk::{read_message, write_message, Message, RpcError};
use serde_json::{json, Value};
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio_tungstenite::tungstenite::Message as WsMessage;

const PROMPT: &str = "ai.prompt";
const CODE: &str = "ai.code";
const PROXY: &str = "http://127.0.0.1:8787";
const SERVICE_AUTH: &str = "Basic b3BlbmNvZGU6Zml4dHVyZQ==";
const PROXY_ENV: [(&str, &str); 3] = [
    ("HTTP_PROXY", PROXY),
    ("HTTPS_PROXY", PROXY),
    ("NO_PROXY", "localhost,127.0.0.1"),
];
const PROMPT_PERMISSIONS: &str = r#"{
  "permissions":[{"action":"*","resource":"*","effect":"deny"}],
  "policies":[{"action":"tool.use","resource":"*","effect":"deny"},
              {"action":"mcp.use","resource":"*","effect":"deny"},
              {"action":"skill.use","resource":"*","effect":"deny"},
              {"action":"plugin.use","resource":"*","effect":"deny"},
              {"action":"websearch.use","resource":"*","effect":"deny"}]
}"#;

fn plugin_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_relay-plugin-ai"))
}

/// A plugin child process speaking the Relay wire protocol.
struct Plugin {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
    logs: Vec<Value>,
}

impl Plugin {
    async fn spawn(log: &Path) -> Self {
        Self::spawn_with_env(log, &[]).await
    }

    async fn spawn_with_env(log: &Path, extra: &[(&str, &str)]) -> Self {
        let mut command = Command::new(plugin_binary());
        command
            .env_clear()
            .env("PATH", "")
            .env("HOME", log.parent().expect("fixture log parent"));
        for (key, value) in extra {
            command.env(key, value);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            _child: child,
            stdin,
            stdout,
            id: 0,
            logs: Vec::new(),
        }
    }

    async fn spawn_proxied(log: &Path) -> Self {
        Self::spawn_with_env(log, &PROXY_ENV).await
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.id += 1;
        write_message(
            &mut self.stdin,
            &Message::request(Some(self.id), method, params),
        )
        .await
        .unwrap();
        loop {
            let message = read_message(&mut self.stdout).await.unwrap().unwrap();
            if message.id.is_none() && message.method.as_deref() == Some("log") {
                self.logs.push(message.params.unwrap_or(Value::Null));
                continue;
            }
            if message.id != Some(self.id) {
                continue;
            }
            return match (message.result, message.error) {
                (Some(result), _) => Ok(result),
                (None, Some(error)) => Err(error),
                _ => panic!("invalid response to {method}"),
            };
        }
    }

    fn take_logs(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.logs)
    }

    async fn ok(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params).await.unwrap()
    }
}

fn options(instance: &str, source: &str) -> Value {
    form_options(instance, source, json!({}))
}

fn form_options(instance: &str, source: &str, form_state: Value) -> Value {
    json!({"instanceId": instance, "source": source, "formState": form_state})
}

fn execute(instance: &str, action: &str, params: Value) -> Value {
    json!({
        "executionId": "execution-1",
        "instanceId": instance,
        "instanceConfig": {},
        "actionId": action,
        "params": params,
        "artifacts": [],
    })
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/bash\n{body}\n")).unwrap();
    std::fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
}

fn fixture_path(directory: &Path, name: &str) -> PathBuf {
    let bin = directory.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    bin.join(name)
}

const ESCAPE_FN: &str = r#"esc() {
  local s=$1
  s=${s//\\/\\\\}
  s=${s//\"/\\\"}
  s=${s//$'\n'/\\n}
  s=${s//$'\r'/\\r}
  printf '%s' "$s"
}
"#;

const ARGS_ONLY: &str = r#"args=""
for arg in "$@"; do
  escaped=$(esc "$arg")
  args="${args},\"${escaped}\""
done
"#;

const ARGS_AND_STDIN: &str = r#"args=""
for arg in "$@"; do
  escaped=$(esc "$arg")
  args="${args},\"${escaped}\""
done
IFS= read -r -d '' stdin || true
"#;

fn log_record(log: &Path) -> String {
    format!(
        r#"printf '{{"cli":"%s","args":[%s],"cwd":"%s","stdin":"%s","env":{{"PATH":"%s","HTTP_PROXY":"%s","HTTPS_PROXY":"%s","NO_PROXY":"%s","NO_COLOR":"%s","FORCE_COLOR":"%s","CLAUDE_CODE_SIMPLE":"%s","CLAUDE_CODE_DISABLE_ADVISOR_TOOL":"%s","CLAUDE_CODE_DISABLE_ARTIFACT":"%s","CLAUDE_CODE_DISABLE_FILE_MENTIONS":"%s","CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS":"%s","CLAUDE_CODE_STARTUP_FAILURE_RESULTS":"%s","ENABLE_CLAUDEAI_MCP_SERVERS":"%s","OPENCODE_DB":"%s","OPENCODE_CONFIG_CONTENT":"%s","OPENCODE_DISABLE_PROJECT_CONFIG":"%s","OPENCODE_CONFIG_PROJECT_DISABLE":"%s","OPENCODE_DISABLE_CLAUDE_CODE":"%s","OPENCODE_SIMULATE":"%s","OPENCODE_PASSWORD":"%s","OPENCODE_FILEWATCHER_DISABLE":"%s","OPENCODE_PTY_HANDOFF":"%s"}}}}\n' \
  "$cli" "${{args#,}}" "$(esc "$PWD")" "$(esc "$stdin")" "$(esc "${{PATH-}}")" "$(esc "${{HTTP_PROXY-}}")" "$(esc "${{HTTPS_PROXY-}}")" "$(esc "${{NO_PROXY-}}")" "$(esc "${{NO_COLOR-}}")" "$(esc "${{FORCE_COLOR-}}")" "$(esc "${{CLAUDE_CODE_SIMPLE-}}")" "$(esc "${{CLAUDE_CODE_DISABLE_ADVISOR_TOOL-}}")" "$(esc "${{CLAUDE_CODE_DISABLE_ARTIFACT-}}")" "$(esc "${{CLAUDE_CODE_DISABLE_FILE_MENTIONS-}}")" "$(esc "${{CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS-}}")" "$(esc "${{CLAUDE_CODE_STARTUP_FAILURE_RESULTS-}}")" "$(esc "${{ENABLE_CLAUDEAI_MCP_SERVERS-}}")" "$(esc "${{OPENCODE_DB-}}")" "$(esc "${{OPENCODE_CONFIG_CONTENT-}}")" "$(esc "${{OPENCODE_DISABLE_PROJECT_CONFIG-}}")" "$(esc "${{OPENCODE_CONFIG_PROJECT_DISABLE-}}")" "$(esc "${{OPENCODE_DISABLE_CLAUDE_CODE-}}")" "$(esc "${{OPENCODE_SIMULATE-}}")" "$(esc "${{OPENCODE_PASSWORD-}}")" "$(esc "${{OPENCODE_FILEWATCHER_DISABLE-}}")" "$(esc "${{OPENCODE_PTY_HANDOFF-}}")" >> '{log}'
"#,
        log = log.display()
    )
}

/// Claude Code background fixture: probes, `agents --json` state, and `--bg`.
fn claude_bg_fixture(
    directory: &Path,
    log: &Path,
    agents: &Path,
    config_dir: &Path,
    version: &str,
) -> PathBuf {
    let exe = fixture_path(directory, "custom-claude");
    let record = log_record(log);
    write_script(
        &exe,
        &format!(
            r#"{ESCAPE_FN}cli=claude
{ARGS_AND_STDIN}{record}case "$1" in
  --version) printf '%s\n' {version} ;;
  auth) printf '%s\n' '{{"loggedIn":true,"configDirectory":"{config_dir}"}}' ;;
  daemon) printf 'not running\ncontrol.sock: unreachable (connect ENOENT /tmp/control.sock)\n'; exit 1 ;;
  agents) while IFS= read -r line || [ -n "$line" ]; do printf '%s\n' "$line"; done < '{agents}' ;;
  stop) : ;;
  *) printf 'backgrounded · 7c5dcf5d\n' ;;
esac
"#,
            version = shell_quote(version),
            config_dir = config_dir.display(),
            agents = agents.display()
        ),
    );
    exe
}

const CLAUDE_SESSION: &str = "7c5dcf5d-1111-4111-8111-111111111111";

fn claude_agents(workspace: &str, state: &str) -> String {
    format!(
        "{}\n",
        json!([{
            "id": "7c5dcf5d",
            "kind": "background",
            "cwd": workspace,
            "startedAt": 9999999999999u64,
            "sessionId": CLAUDE_SESSION,
            "state": state,
        }])
    )
}

fn claude_transcript(
    workspace: &str,
    prompt: &str,
    text: &str,
    model: &str,
    stop_reason: &str,
) -> String {
    let common = json!({
        "sessionId": CLAUDE_SESSION,
        "cwd": workspace,
        "version": "2.1.358",
        "sessionKind": "bg",
        "isSidechain": false,
    });
    let mut user = common.clone();
    user["type"] = json!("user");
    user["uuid"] = json!("22222222-2222-4222-8222-222222222222");
    user["parentUuid"] = Value::Null;
    user["origin"] = json!({"kind": "human"});
    user["turnOrigin"] = json!("human");
    user["turnPosition"] = json!({"promptIndex": 1, "turnIndex": 1});
    user["message"] = json!({"role": "user", "content": prompt});

    let mut assistant = common.clone();
    assistant["type"] = json!("assistant");
    assistant["uuid"] = json!("33333333-3333-4333-8333-333333333333");
    assistant["parentUuid"] = json!("22222222-2222-4222-8222-222222222222");
    assistant["madeBy"] = json!("model");
    assistant["apiBlockIndex"] = json!(0);
    assistant["message"] = json!({
        "role": "assistant",
        "type": "message",
        "id": "msg_fixture",
        "model": model,
        "content": [{"type": "text", "text": text}],
        "stop_reason": stop_reason,
    });

    let mut end = common;
    end["type"] = json!("system");
    end["uuid"] = json!("44444444-4444-4444-8444-444444444444");
    end["parentUuid"] = json!("33333333-3333-4333-8333-333333333333");
    end["subtype"] = json!("turn_duration");

    format!(
        "{}\n{}\n{}\n",
        user.to_string(),
        assistant.to_string(),
        end.to_string()
    )
}

fn write_transcript(config_dir: &Path, workspace: &str, content: &str) -> PathBuf {
    let key: String = workspace
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    let path = config_dir
        .join("projects")
        .join(key)
        .join(format!("{CLAUDE_SESSION}.jsonl"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
    path
}

/// OpenCode `models --standalone` fixture: logs argv/cwd/stdin/env and prints
/// catalog lines.
fn opencode_models_cli(directory: &Path, log: &Path, catalog: &str) -> PathBuf {
    let exe = fixture_path(directory, "custom-opencode");
    let record = log_record(log);
    write_script(
        &exe,
        &format!(
            r#"{ESCAPE_FN}cli=opencode
{ARGS_AND_STDIN}{record}printf '%s' {catalog}
"#,
            catalog = shell_quote(catalog)
        ),
    );
    exe
}

/// OpenCode private `serve --stdio` fixture for `ai.prompt`: logs the
/// invocation, prints the readiness URL, then stays alive until stdin closes.
fn opencode_serve(
    directory: &Path,
    log: &Path,
    port: u16,
    credential: &Path,
    pid: &Path,
) -> PathBuf {
    let exe = fixture_path(directory, "custom-opencode");
    let record = log_record(log);
    write_script(
        &exe,
        &format!(
            r#"{ESCAPE_FN}cli=opencode
{ARGS_ONLY}{record}printf '%s' "$$" > '{pid}'
printf '%s' "$OPENCODE_PASSWORD" > '{credential}'
printf '{{"url":"http://127.0.0.1:{port}"}}\n'
while IFS= read -r _; do :; done
"#,
            credential = credential.display(),
            pid = pid.display()
        ),
    );
    exe
}

/// OpenCode `debug paths state` helper for code dispatch: records PATH and
/// prints the state dir.
fn opencode_registry(directory: &Path, log: &Path) -> PathBuf {
    let exe = fixture_path(directory, "custom-opencode");
    write_script(
        &exe,
        &format!(
            r#"printf '{{"path":"%s"}}\n' "$PATH" >> '{log}'
printf '%s\n' '{dir}'
"#,
            log = log.display(),
            dir = log.parent().expect("fixture log parent").display()
        ),
    );
    exe
}

/// Claude Code `--bg` launcher for code dispatch: records the invocation and
/// prints a receipt.
fn claude_launcher(directory: &Path, log: &Path) -> PathBuf {
    let exe = fixture_path(directory, "custom-claude");
    let record = log_record(log);
    write_script(
        &exe,
        &format!(
            r#"{ESCAPE_FN}cli=claude
{ARGS_AND_STDIN}{record}printf 'backgrounded · 7c5dcf5d\n'
"#,
        ),
    );
    exe
}

/// Codex App Server stdio fixture for `ai.prompt`: line-delimited JSON-RPC.
fn codex_stdio_fixture(
    directory: &Path,
    log: &Path,
    echo_option: bool,
    status: &str,
    mixed_phases: bool,
    reroute: Option<&str>,
    restricted_action: Option<&str>,
) -> PathBuf {
    let exe = fixture_path(directory, "custom-codex");
    let record = log_record(log);
    let echo = if echo_option {
        r#""isolatedDynamicTools":true,"approvalPolicy":"never","sandbox":{"type":"readOnly","networkAccess":false},"#
    } else {
        ""
    };
    let items = if mixed_phases {
        r#"printf '{"jsonrpc":"2.0","method":"item/completed","params":{"threadId":"thread_fixture","turnId":"turn_fixture","item":{"type":"agentMessage","id":"item_1","phase":"commentary","text":"thinking"}}}\n'
      printf '{"jsonrpc":"2.0","method":"item/completed","params":{"threadId":"thread_fixture","turnId":"turn_fixture","item":{"type":"agentMessage","id":"item_2","phase":"partial_answer","text":"partial"}}}\n'
      printf '{"jsonrpc":"2.0","method":"item/completed","params":{"threadId":"thread_fixture","turnId":"turn_fixture","item":{"type":"agentMessage","id":"item_3","phase":"final_answer","text":"Hello world"}}}\n'"#
    } else {
        r#"printf '{"jsonrpc":"2.0","method":"item/completed","params":{"threadId":"thread_fixture","turnId":"turn_fixture","item":{"type":"agentMessage","id":"item_fixture","text":"Hello world"}}}\n'"#
    };
    let reroute_event = reroute
        .map(|model| {
            format!(
                r#"printf '{{"jsonrpc":"2.0","method":"model/rerouted","params":{{"threadId":"thread_fixture","turnId":"turn_fixture","fromModel":"gpt-5","toModel":"{model}"}}}}\n'"#
            )
        })
        .unwrap_or_default();
    let early_action = if restricted_action == Some("before") {
        r#"printf '{"jsonrpc":"2.0","method":"item/started","params":{"threadId":"thread_fixture","turnId":"turn_other","item":{"type":"commandExecution","id":"item_other"}}}\n'
      printf '{"jsonrpc":"2.0","method":"item/started","params":{"threadId":"thread_fixture","turnId":"turn_fixture","item":{"type":"commandExecution","id":"item_action"}}}\n'
      "#
    } else {
        ""
    };
    let late_action = if restricted_action == Some("after") {
        r#"printf '{"jsonrpc":"2.0","method":"item/completed","params":{"threadId":"thread_fixture","turnId":"turn_fixture","item":{"type":"mcpToolCall","id":"item_after"}}}\n'
      "#
    } else {
        ""
    };
    write_script(
        &exe,
        &format!(
            r#"{ESCAPE_FN}cli=codex
{ARGS_ONLY}{record}while IFS= read -r line; do
  printf '{{"request":%s}}\n' "$line" >> '{log}'
  id=0
  if [[ "$line" =~ \"id\":([0-9]+) ]]; then id=${{BASH_REMATCH[1]}}; fi
  case "$line" in
    *'"method":"initialize"'*|*'"method": "initialize"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"userAgent":"fixture"}}}}\n' "$id" ;;
    *'"method":"model/list"'*|*'"method": "model/list"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"data":[{{"model":"gpt-5","displayName":"GPT-5","hidden":false}},{{"model":"hidden","displayName":"Hidden","hidden":true}}],"nextCursor":null}}}}\n' "$id" ;;
    *'"method":"thread/start"'*|*'"method": "thread/start"'*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{{echo}"model":"gpt-5","modelProvider":"openai","thread":{{"id":"thread_fixture"}}}}}}\n' "$id" ;;
    *'"method":"turn/start"'*|*'"method": "turn/start"'*)
      {early_action}
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"turn_fixture","status":"inProgress"}}}}}}\n' "$id"
      {items}
      {late_action}
      {reroute_event}
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"thread_fixture","turn":{{"id":"turn_fixture","status":"{status}","error":null}}}}}}\n'
      ;;
  esac
done
"#,
            log = log.display(),
            status = status
        ),
    );
    exe
}

fn project(directory: &Path, name: &str) -> String {
    let path = directory.join(name);
    std::fs::create_dir(&path).unwrap();
    path.canonicalize().unwrap().to_str().unwrap().to_string()
}

fn log_entries(log: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(log) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn values(options: &Value) -> Vec<&str> {
    options
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["value"].as_str().unwrap())
        .collect()
}

fn assert_guarded_args(entry: &Value, allowed: &[&str]) {
    let args: Vec<String> = entry["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap().to_string())
        .collect();
    assert!(!args.iter().any(|arg| arg == "/bin/sh" || arg == "-c"));
    for flag in allowed {
        assert!(args.iter().any(|arg| arg == flag), "missing {flag}");
    }
    for arg in &args {
        assert!(
            !arg.contains("dangerously")
                && !arg.contains("permission")
                && !arg.contains("approval")
                && !arg.starts_with("--allowedTools"),
            "unexpected permission flag {arg}"
        );
    }
}

fn assert_ephemeral_cwd(cwd: &str, workspace: Option<&str>, directory: &Path) {
    assert!(Path::new(cwd).is_absolute());
    if let Some(workspace) = workspace {
        assert_ne!(cwd, workspace);
    }
    assert_ne!(cwd, directory.to_str().unwrap());
    assert!(
        !Path::new(cwd).exists(),
        "temporary cwd must be removed after the call"
    );
}

fn assert_proxy(entry: &Value) {
    let env = &entry["env"];
    assert_eq!(env["HTTP_PROXY"], PROXY);
    assert_eq!(env["HTTPS_PROXY"], PROXY);
    assert_eq!(env["NO_PROXY"].as_str().unwrap(), "localhost,127.0.0.1");
}

fn assert_claude_guards(entry: &Value) {
    let env = &entry["env"];
    assert_guarded_args(entry, &["--safe-mode", "--disallowedTools"]);
    assert_proxy(entry);
    assert_eq!(env["NO_COLOR"], "1");
    assert_eq!(env["FORCE_COLOR"], "");
    assert_eq!(env["CLAUDE_CODE_SIMPLE"], "");
    assert_eq!(env["CLAUDE_CODE_DISABLE_ADVISOR_TOOL"], "1");
    assert_eq!(env["CLAUDE_CODE_DISABLE_FILE_MENTIONS"], "1");
}

fn assert_opencode_guards(entry: &Value) {
    assert_proxy(entry);
    assert_eq!(entry["env"]["OPENCODE_DB"], ":memory:");
    assert_eq!(entry["env"]["OPENCODE_CONFIG_PROJECT_DISABLE"], "1");
    assert_eq!(entry["env"]["OPENCODE_DISABLE_PROJECT_CONFIG"], "1");
    assert_eq!(entry["env"]["OPENCODE_DISABLE_CLAUDE_CODE"], "1");
    assert_eq!(entry["env"]["OPENCODE_SIMULATE"], "");
    let permissions: Value =
        serde_json::from_str::<Value>(entry["env"]["OPENCODE_CONFIG_CONTENT"].as_str().unwrap())
            .unwrap();
    assert_eq!(
        permissions,
        serde_json::from_str::<Value>(PROMPT_PERMISSIONS).unwrap()
    );
}

async fn native_request(listener: &TcpListener) -> (TcpStream, String, Value, String) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(socket);
    let mut request = String::new();
    reader.read_line(&mut request).await.unwrap();
    let mut line = String::new();
    let mut length = 0;
    let mut authorization = String::new();
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).await.unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap();
        } else if name.eq_ignore_ascii_case("authorization") {
            authorization = value.trim().to_string();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap();
    let body = if length == 0 {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    (reader.into_inner(), request, body, authorization)
}

async fn native_reply(socket: TcpStream, body: Value) {
    native_reply_raw(socket, "200 OK", &body.to_string()).await;
}

async fn native_reply_raw(mut socket: TcpStream, status: &str, body: &str) {
    socket
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
}

fn base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let bytes = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(TABLE[(bytes[0] >> 2) as usize] as char);
        out.push(TABLE[(((bytes[0] & 3) << 4) | (bytes[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((bytes[1] & 15) << 2) | (bytes[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(bytes[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[tokio::test]
async fn ai_manifest_options_and_start_validation() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("agent.log");
    let exe = opencode_models_cli(
        directory.path(),
        &log,
        "anthropic/claude-sonnet-4\nopenai/gpt-5\nanthropic/claude-sonnet-4\n",
    );
    let mut plugin = Plugin::spawn_proxied(&log).await;
    let manifest = plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    assert_eq!(manifest["id"], "ai");
    assert_eq!(manifest["type"], "ai");
    assert_eq!(manifest["hostVersion"], "^0.1");
    assert_eq!(
        manifest["configSchema"]["required"],
        json!(["tool", "path"])
    );
    let mut tools: Vec<&str> = manifest["configSchema"]["properties"]["tool"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool.as_str().unwrap())
        .collect();
    tools.sort();
    assert_eq!(tools, vec!["claude-code", "codex", "opencode"]);
    let actions = manifest["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0]["id"], PROMPT);
    assert_eq!(actions[0]["schema"]["required"], json!(["prompt"]));
    assert_eq!(actions[1]["id"], CODE);
    assert!(actions[1]["schema"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("workspaceDir")));
    for action in actions {
        let schema = &action["schema"];
        assert!(schema["properties"].get("tool").is_none());
        assert!(schema["properties"].get("path").is_none());
        assert_eq!(schema["properties"]["model"]["x-options-source"], "models");
        assert_eq!(
            schema["properties"]["model"]["x-depends-on"],
            json!(["workspaceDir"])
        );
    }

    // Syntax-only startup: no binary probe, but strict absolute NUL-free path.
    for config in [
        json!({"path": exe}),
        json!({"tool": "opencode"}),
        json!({"tool": "opencode", "path": ""}),
        json!({"tool": "opencode", "path": "relative/opencode"}),
        json!({"tool": "opencode", "path": "/tmp/opencode\0"}),
        json!({"tool": "opencode", "path": [exe]}),
        json!({"tool": "unknown", "path": exe}),
        json!({"tool": "opencode", "path": exe, "workspaceDir": directory.path()}),
    ] {
        assert!(plugin
            .call("start", json!({"instanceId": "invalid", "config": config}))
            .await
            .is_err());
    }
    let missing = directory.path().join("does-not-exist");
    plugin
        .ok(
            "start",
            json!({"instanceId": "opencode", "config": {"tool": "opencode", "path": exe}}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "future", "config": {"tool": "opencode", "path": missing}}),
        )
        .await;
    assert!(plugin
        .call("options", options("opencode", "other"))
        .await
        .is_err());
    assert!(plugin
        .call(
            "execute",
            execute("opencode", "unknown.action", json!({"prompt": "x"}))
        )
        .await
        .is_err());

    let models = plugin.ok("options", options("opencode", "models")).await;
    assert_eq!(
        values(&models),
        vec!["anthropic/claude-sonnet-4", "openai/gpt-5"]
    );
    assert_eq!(models[0]["label"], "anthropic/claude-sonnet-4");
    let cwd = log_entries(&log)
        .iter()
        .rev()
        .find(|entry| entry["args"][0] == "models")
        .unwrap()["cwd"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ephemeral_cwd(&cwd, None, directory.path());

    let workspace = project(directory.path(), "project space");
    let models = plugin
        .ok(
            "options",
            form_options("opencode", "models", json!({"workspaceDir": workspace})),
        )
        .await;
    assert_eq!(
        values(&models),
        vec!["anthropic/claude-sonnet-4", "openai/gpt-5"]
    );
    let entry = log_entries(&log)
        .into_iter()
        .rev()
        .find(|entry| entry["args"][0] == "models")
        .unwrap();
    assert_eq!(entry["cwd"], workspace);
    assert_eq!(entry["args"], json!(["models", "--standalone"]));
    assert_guarded_args(&entry, &["--standalone"]);
    assert_opencode_guards(&entry);
    assert!(plugin
        .call(
            "options",
            form_options("opencode", "models", json!({"workspaceDir": "relative"})),
        )
        .await
        .is_err());
    assert!(plugin
        .call("options", options("missing", "models"))
        .await
        .is_err());
}

#[tokio::test]
async fn ai_prompt_claude_dispatches_bg_and_reads_linked_transcript() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("agent.log");
    let agents = directory.path().join("agents.json");
    let config_dir = directory.path();
    let exe = claude_bg_fixture(
        directory.path(),
        &log,
        &agents,
        config_dir,
        "2.1.358 (Claude Code)",
    );
    let workspace = project(directory.path(), "project space");
    let mut plugin = Plugin::spawn_proxied(&log).await;
    plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "claude", "config": {"tool": "claude-code", "path": exe}, "timeoutSeconds": 5}),
        )
        .await;

    // Prompt requires a trusted workspaceDir.
    assert!(plugin
        .call(
            "execute",
            execute("claude", PROMPT, json!({"prompt": "hello"})),
        )
        .await
        .is_err());
    assert!(log_entries(&log).is_empty());

    std::fs::write(&agents, claude_agents(&workspace, "done")).unwrap();
    let transcript = write_transcript(
        config_dir,
        &workspace,
        &claude_transcript(
            &workspace,
            "hello",
            "Hello world",
            "claude-sonnet-4-5-20250929",
            "end_turn",
        ),
    );
    let output = plugin
        .ok(
            "execute",
            execute(
                "claude",
                PROMPT,
                json!({"model": "claude-sonnet-4-5", "prompt": "hello", "workspaceDir": workspace}),
            ),
        )
        .await;
    assert_eq!(
        output["output"],
        json!({
            "text":"Hello world","tool":"claude-code",
            "model":"claude-sonnet-4-5-20250929","provider":null,"stopReason":"end_turn"
        })
    );

    let entries = log_entries(&log);
    assert_eq!(entries[0]["args"], json!(["auth", "status"]));
    let launch = entries
        .iter()
        .find(|entry| entry["args"][0] == "--bg")
        .unwrap();
    assert_eq!(launch["cwd"], workspace);
    assert_eq!(
        launch["env"]["PATH"],
        directory.path().join("bin").to_str().unwrap()
    );
    assert_claude_guards(launch);
    let args = launch["args"].as_array().unwrap();
    assert!(!args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            Some("--print" | "--input-format" | "--output-format")
        )
    }));
    let settings_index = args
        .iter()
        .position(|arg| arg == "--settings")
        .expect("worker settings");
    let settings_text = &args[settings_index + 1];
    let settings: Value = serde_json::from_str(settings_text.as_str().unwrap()).unwrap();
    assert_eq!(
        settings,
        json!({
            "disableAllHooks": true,
            "enableArtifact": false,
            "disableClaudeAiConnectors": true,
            "includeGitInstructions": false,
            "env": {
                "CLAUDE_CODE_DISABLE_ADVISOR_TOOL": "1",
                "CLAUDE_CODE_DISABLE_FILE_MENTIONS": "1"
            }
        })
    );
    assert_eq!(
        launch["args"],
        json!([
            "--bg",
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
            settings_text,
            "--model",
            "claude-sonnet-4-5",
            "--",
            "hello"
        ])
    );
    assert!(entries.iter().any(|entry| {
        entry["args"] == json!(["agents", "--json", "--all", "--cwd", workspace])
    }));
    assert!(entries
        .iter()
        .any(|entry| entry["args"] == json!(["stop", CLAUDE_SESSION])));

    // Reported model is returned as-is even when it differs from the requested alias or ID.
    let output = plugin
        .ok(
            "execute",
            execute(
                "claude",
                PROMPT,
                json!({"model": "claude-opus-4-1", "prompt": "hello", "workspaceDir": workspace}),
            ),
        )
        .await;
    assert_eq!(output["output"]["model"], "claude-sonnet-4-5-20250929");

    // Failed or blocked background states never produce a reply.
    for (state, message) in [
        ("failed", "failed or stopped"),
        ("blocked", "requires input"),
    ] {
        std::fs::write(&agents, claude_agents(&workspace, state)).unwrap();
        let error = plugin
            .call(
                "execute",
                execute(
                    "claude",
                    PROMPT,
                    json!({"prompt": "hello", "workspaceDir": workspace}),
                ),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, -32000);
        assert!(error.message.contains(message), "{error:?}");
    }
    std::fs::write(&agents, claude_agents(&workspace, "working")).unwrap();

    // A prompt with no terminal transcript is bounded by the instance timeout,
    // reported as unknown, and stopped without retrying.
    std::fs::remove_file(&transcript).unwrap();
    plugin
        .ok(
            "start",
            json!({"instanceId": "claude-short", "config": {"tool": "claude-code", "path": exe}, "timeoutSeconds": 1}),
        )
        .await;
    let started = std::time::Instant::now();
    let error = plugin
        .call(
            "execute",
            execute(
                "claude-short",
                PROMPT,
                json!({"prompt": "hang", "workspaceDir": workspace}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, -32002);
    assert!(started.elapsed() < Duration::from_secs(3));
}

async fn opencode_credential(path: &Path) -> String {
    for _ in 0..800 {
        if let Ok(text) = std::fs::read_to_string(path) {
            if !text.is_empty() {
                return text;
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("missing OpenCode credential");
}

async fn serve_auth(credential: &Path) -> String {
    let credential = opencode_credential(credential).await;
    format!(
        "Basic {}",
        base64(format!("opencode:{credential}").as_bytes())
    )
}

fn fixture_cwd(log: &Path) -> String {
    log_entries(log).last().unwrap()["cwd"]
        .as_str()
        .unwrap()
        .to_string()
}

fn prompt_permissions() -> Value {
    serde_json::from_str::<Value>(PROMPT_PERMISSIONS).unwrap()["permissions"].clone()
}

#[tokio::test]
async fn ai_prompt_opencode_private_server_collects_messages() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("agent.log");
    let credential_path = directory.path().join("credential");
    let pid_path = directory.path().join("pid");
    let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
    let port = listener.local_addr().unwrap().port();
    let exe = opencode_serve(directory.path(), &log, port, &credential_path, &pid_path);
    let workspace = project(directory.path(), "project space");
    let mut plugin = Plugin::spawn_proxied(&log).await;
    plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "opencode", "config": {"tool": "opencode", "path": exe}, "timeoutSeconds": 5}),
        )
        .await;

    // Invalid model ID fails before the private server starts.
    assert!(plugin
        .call(
            "execute",
            execute(
                "opencode",
                PROMPT,
                json!({"model": "nope", "prompt": "hello"}),
            ),
        )
        .await
        .is_err());
    assert!(log_entries(&log).is_empty());
    plugin.take_logs();

    // Omitted workspaceDir runs the private server in an ephemeral directory.
    let log_path = log.clone();
    let task_listener = listener.clone();
    let _ = std::fs::remove_file(&pid_path);
    let _ = std::fs::remove_file(&credential_path);
    let credential = credential_path.clone();
    let server = tokio::spawn(async move {
        let auth = serve_auth(&credential).await;
        let cwd = fixture_cwd(&log_path);
        let model = json!({"providerID": "openai", "id": "gpt-5"});
        let permissions = prompt_permissions();
        opencode_submit(
            &task_listener,
            &OpenCodeSubmit {
                auth: &auth,
                workspace: &cwd,
                title: "Relay task (ai.prompt)",
                text: "summarize the sample",
                model: Some(&model),
                permissions: Some(&permissions),
                receipt_session: "ses_fixture",
            },
        )
        .await;
        opencode_wait(&task_listener, &auth).await;
        opencode_history(
            &task_listener,
            &auth,
            &opencode_reply("summarize the sample"),
        )
        .await;
        assert!(
            tokio::time::timeout(Duration::from_millis(100), task_listener.accept())
                .await
                .is_err()
        );
    });
    let output = plugin
        .ok(
            "execute",
            execute(
                "opencode",
                PROMPT,
                json!({"model": "openai/gpt-5", "prompt": "summarize the sample"}),
            ),
        )
        .await;
    assert_eq!(
        output["output"],
        json!({"text":"Hello world","tool":"opencode","model":"openai/gpt-5","provider":"openai","stopReason":"end_turn"})
    );
    let lines = assert_opencode_logs(
        &plugin.take_logs(),
        "execution-1",
        "summarize the sample",
        "Hello world",
        &std::fs::read_to_string(&credential_path).unwrap(),
    );
    let start = lines
        .iter()
        .position(|line| {
            let lower = line.to_lowercase();
            lower.contains("ai action started")
                && lower.contains("action=ai.prompt")
                && lower.contains("tool=opencode")
        })
        .expect("start log must mention tool and action");
    assert!(log_contains(&lines, "budget") || log_contains(&lines, "timeout"));
    let ready = lines
        .iter()
        .position(|line| line.contains("readiness confirmed pid="))
        .expect("readiness log");
    let receipt = lines
        .iter()
        .position(|line| line.contains("status=queued") && line.contains("session_id=ses_fixture"))
        .expect("queued prompt receipt log with validated session ID");
    let wait = lines
        .iter()
        .position(|line| line.to_lowercase().contains("wait"))
        .expect("wait log");
    let history = lines
        .iter()
        .position(|line| line.to_lowercase().contains("history"))
        .expect("history log");
    assert!(start < ready && ready < receipt && receipt < wait && wait < history);
    let terminal = lines.last().unwrap().to_lowercase();
    assert!(
        terminal.contains("succeeded") || terminal.contains("completed"),
        "unexpected terminal log: {terminal}"
    );
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    let entries = log_entries(&log);
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(
        entry["args"],
        json!(["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"])
    );
    assert_guarded_args(entry, &["serve", "--stdio"]);
    assert_ephemeral_cwd(
        entry["cwd"].as_str().unwrap(),
        Some(workspace.as_str()),
        directory.path(),
    );
    assert_opencode_guards(entry);
    assert_eq!(
        entry["env"]["OPENCODE_PASSWORD"],
        std::fs::read_to_string(&credential_path).unwrap()
    );
    assert_eq!(entry["env"]["OPENCODE_FILEWATCHER_DISABLE"], "1");
    assert_eq!(entry["env"]["OPENCODE_PTY_HANDOFF"], "");

    // Supplied workspaceDir is the private server cwd and the HTTP location.
    let log_path = log.clone();
    let credential = credential_path.clone();
    let expected_workspace = workspace.clone();
    let task_listener = listener.clone();
    let _ = std::fs::remove_file(&pid_path);
    let _ = std::fs::remove_file(&credential_path);
    let server = tokio::spawn(async move {
        let auth = serve_auth(&credential).await;
        let cwd = fixture_cwd(&log_path);
        assert_eq!(cwd, expected_workspace);
        let permissions = prompt_permissions();
        opencode_submit(
            &task_listener,
            &OpenCodeSubmit {
                auth: &auth,
                workspace: &cwd,
                title: "Relay task (ai.prompt)",
                text: "again",
                model: None,
                permissions: Some(&permissions),
                receipt_session: "ses_fixture",
            },
        )
        .await;
        opencode_wait(&task_listener, &auth).await;
        opencode_history(&task_listener, &auth, &opencode_reply("again")).await;
    });
    let output = plugin
        .ok(
            "execute",
            execute(
                "opencode",
                PROMPT,
                json!({"prompt": "again", "workspaceDir": workspace}),
            ),
        )
        .await;
    assert_eq!(output["output"]["text"], "Hello world");
    assert_eq!(output["output"]["model"], "openai/gpt-5");
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    let entries = log_entries(&log);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1]["cwd"], workspace);
    assert_opencode_guards(&entries[1]);

    // A failed idle outcome in the message history does not produce a reply.
    let mut failed = opencode_reply("hello");
    failed[2]["outcome"] = json!("failed");
    let log_path = log.clone();
    let credential = credential_path.clone();
    let task_listener = listener.clone();
    let _ = std::fs::remove_file(&pid_path);
    let _ = std::fs::remove_file(&credential_path);
    let server = tokio::spawn(async move {
        let auth = serve_auth(&credential).await;
        let cwd = fixture_cwd(&log_path);
        let permissions = prompt_permissions();
        opencode_submit(
            &task_listener,
            &OpenCodeSubmit {
                auth: &auth,
                workspace: &cwd,
                title: "Relay task (ai.prompt)",
                text: "hello",
                model: None,
                permissions: Some(&permissions),
                receipt_session: "ses_fixture",
            },
        )
        .await;
        opencode_wait(&task_listener, &auth).await;
        opencode_history(&task_listener, &auth, &failed).await;
    });
    let error = plugin
        .call(
            "execute",
            execute("opencode", PROMPT, json!({"prompt": "hello"})),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, -32000);
    assert!(error.message.contains("failed prompt"), "{error:?}");
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();

    // A wait timeout after the queued receipt is uncertain, with no history or retry.
    plugin
        .ok(
            "start",
            json!({"instanceId": "opencode-short", "config": {"tool": "opencode", "path": exe}, "timeoutSeconds": 2}),
        )
        .await;
    let mut params = execute("opencode-short", PROMPT, json!({"prompt": "timeout-check"}));
    params["executionId"] = json!("execution-timeout");
    plugin.take_logs();
    let log_path = log.clone();
    let credential = credential_path.clone();
    let task_listener = listener.clone();
    let _ = std::fs::remove_file(&pid_path);
    let _ = std::fs::remove_file(&credential_path);
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let auth = serve_auth(&credential).await;
        let cwd = fixture_cwd(&log_path);
        opencode_submit(
            &task_listener,
            &OpenCodeSubmit {
                auth: &auth,
                workspace: &cwd,
                title: "Relay task (ai.prompt)",
                text: "timeout-check",
                model: None,
                permissions: Some(&prompt_permissions()),
                receipt_session: "ses_fixture",
            },
        )
        .await;
        let (_socket, request, body, got_auth) = native_request(&task_listener).await;
        assert_eq!(got_auth, auth);
        assert_eq!(
            request,
            "POST /api/experimental/session/ses_fixture/wait HTTP/1.1\r\n"
        );
        assert!(body.is_null() || body == json!({}));
        // Hold the wait request open without replying until the plugin gives up.
        tokio::time::timeout(Duration::from_secs(3), done_rx)
            .await
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(150), task_listener.accept())
                .await
                .is_err(),
            "no history or retry after a wait timeout"
        );
    });
    let error = plugin.call("execute", params).await.unwrap_err();
    assert_eq!(error.code, -32002);
    let lower = error.message.to_lowercase();
    assert!(
        lower.contains("wait") && (lower.contains("timed out") || lower.contains("timeout")),
        "{error:?}"
    );
    let _ = done_tx.send(());
    tokio::time::timeout(Duration::from_secs(4), server)
        .await
        .unwrap()
        .unwrap();
    let lines = assert_opencode_logs(
        &plugin.take_logs(),
        "execution-timeout",
        "timeout-check",
        "",
        &std::fs::read_to_string(&credential_path).unwrap(),
    );
    let start = lines
        .iter()
        .position(|line| {
            let lower = line.to_lowercase();
            lower.contains("ai action started")
                && lower.contains("action=ai.prompt")
                && lower.contains("tool=opencode")
        })
        .expect("start log must mention tool and action");
    let receipt = lines
        .iter()
        .position(|line| line.contains("status=queued") && line.contains("session_id=ses_fixture"))
        .expect("queued prompt receipt log with validated session ID");
    let wait_failure = lines
        .iter()
        .position(|line| {
            let lower = line.to_lowercase();
            lower.contains("wait") && (lower.contains("timed out") || lower.contains("timeout"))
        })
        .expect("wait timeout log must identify stage and timeout");
    assert!(start < receipt && receipt < wait_failure);
    let terminal = lines.last().unwrap().to_lowercase();
    assert!(
        terminal.contains("unknown"),
        "unexpected terminal log: {terminal}"
    );
    assert!(
        !log_contains(&lines, "history"),
        "no history should be fetched after a wait timeout: {lines:?}"
    );
}

/// Registers the fake OpenCode shared service for the instance executable.
fn opencode_service(directory: &Path, listener: &TcpListener) {
    std::fs::write(
        directory.join("service.json"),
        json!({"version":"2.6.7","url":format!("http://{}",listener.local_addr().unwrap()),"password":"fixture"}).to_string(),
    )
    .unwrap();
}

struct OpenCodeSubmit<'a> {
    auth: &'a str,
    workspace: &'a str,
    title: &'a str,
    text: &'a str,
    model: Option<&'a Value>,
    permissions: Option<&'a Value>,
    receipt_session: &'a str,
}

/// Serves one session creation and prompt submission.
async fn opencode_submit(listener: &TcpListener, expected: &OpenCodeSubmit<'_>) {
    let (socket, request, body, auth) = native_request(listener).await;
    assert_eq!(auth, expected.auth);
    assert_eq!(request, "POST /api/session HTTP/1.1\r\n");
    assert_eq!(body["location"]["directory"], json!(expected.workspace));
    assert_eq!(body["title"], json!(expected.title));
    assert_eq!(body.get("model"), expected.model);
    assert_eq!(body.get("permissions"), expected.permissions);
    let mut session = json!({"id": "ses_fixture"});
    if let Some(permissions) = expected.permissions {
        session["location"] = body["location"].clone();
        session["permissions"] = permissions.clone();
        if let Some(model) = expected.model {
            session["model"] = model.clone();
        }
    }
    native_reply(socket, json!({"data": session})).await;

    let (socket, request, body, auth) = native_request(listener).await;
    assert_eq!(auth, expected.auth);
    assert_eq!(request, "POST /api/session/ses_fixture/prompt HTTP/1.1\r\n");
    assert_eq!(body, json!({"text": expected.text}));
    native_reply(
        socket,
        json!({"data":{"id":"msg_fixture","sessionID":expected.receipt_session,"type":"user"}}),
    )
    .await;
}

/// Serves one `POST /api/experimental/session/ses_fixture/wait` (204 empty).
async fn opencode_wait(listener: &TcpListener, auth: &str) {
    let (socket, request, body, got_auth) = native_request(listener).await;
    assert_eq!(got_auth, auth);
    assert_eq!(
        request,
        "POST /api/experimental/session/ses_fixture/wait HTTP/1.1\r\n"
    );
    assert!(body.is_null() || body == json!({}));
    native_reply_raw(socket, "204 No Content", "").await;
}

/// Serves one `GET /api/session/ses_fixture/message` history request.
async fn opencode_history(listener: &TcpListener, auth: &str, messages: &Value) {
    let (socket, request, body, got_auth) = native_request(listener).await;
    assert_eq!(got_auth, auth);
    let mut request = request.split_whitespace();
    assert_eq!(request.next(), Some("GET"));
    let uri = reqwest::Url::parse(&format!("http://fixture{}", request.next().unwrap())).unwrap();
    assert_eq!(uri.path(), "/api/session/ses_fixture/message");
    assert_eq!(uri.query(), Some("limit=200&order=asc"));
    assert!(body.is_null());
    native_reply(socket, json!({"data": messages})).await;
}

fn opencode_reply(prompt: &str) -> Value {
    json!([
        {"type":"user","id":"msg_fixture","text":prompt},
        {"type":"assistant","id":"msg_reply",
         "content":[
            {"type":"reasoning","text":"hidden"},
            {"type":"text","text":"Hello "},
            {"type":"text","text":"world"}
         ],
         "finish":"stop","time":{"completed":1},
         "model":{"providerID":"openai","id":"gpt-5"}},
        {"type":"idle","id":"msg_idle","outcome":"succeeded"}
    ])
}

fn assert_opencode_logs(
    logs: &[Value],
    execution_id: &str,
    prompt: &str,
    response: &str,
    credential: &str,
) -> Vec<String> {
    assert!(!logs.is_empty(), "missing diagnostic log notifications");
    assert!(
        logs.iter()
            .all(|entry| entry["executionId"] == execution_id),
        "log notifications must be correlated to {execution_id}"
    );
    let lines: Vec<String> = logs
        .iter()
        .map(|entry| {
            entry["message"]
                .as_str()
                .expect("log message must be a string")
                .to_string()
        })
        .collect();
    let prompt = prompt.to_lowercase();
    let response = response.to_lowercase();
    let mut last_elapsed_ms = 0u128;
    for line in &lines {
        let lower = line.to_lowercase();
        assert!(!lower.contains(&prompt), "prompt leaked into log: {line}");
        assert!(
            response.is_empty() || !lower.contains(&response),
            "response leaked into log: {line}"
        );
        assert!(
            !line.contains(credential),
            "credential leaked into log: {line}"
        );
        assert!(
            !lower.contains("authorization")
                && !lower.contains("basic ")
                && !lower.contains("password")
                && !lower.contains("secret"),
            "auth or credential leaked into log: {line}"
        );
        let elapsed_ms: u128 = line
            .split("elapsed_ms=")
            .nth(1)
            .and_then(|tail| tail.split(|ch: char| !ch.is_ascii_digit()).next())
            .and_then(|digits| digits.parse().ok())
            .unwrap_or_else(|| panic!("missing elapsed metadata: {line}"));
        assert!(
            elapsed_ms >= last_elapsed_ms,
            "log notifications out of chronological order: {lines:?}"
        );
        last_elapsed_ms = elapsed_ms;
    }
    lines
}

fn log_contains(lines: &[String], needle: &str) -> bool {
    lines
        .iter()
        .any(|line| line.to_lowercase().contains(needle))
}

#[tokio::test]
async fn ai_code_validates_and_dispatches_without_waiting_for_a_reply() {
    let directory = tempfile::tempdir().unwrap();
    let bin = directory.path().join("bin");
    let log = directory.path().join("agent.log");
    let opencode_exe = opencode_registry(directory.path(), &log);
    let workspace = project(directory.path(), "project space");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    opencode_service(directory.path(), &listener);
    let expected_workspace = workspace.clone();
    let native = tokio::spawn(async move {
        for (text, receipt_session, model) in [
            (
                "  update the test  ",
                "ses_fixture",
                Some(json!({"providerID":"test","id":"fixtures/chat"})),
            ),
            ("retry check", "ses_other", None),
        ] {
            opencode_submit(
                &listener,
                &OpenCodeSubmit {
                    auth: SERVICE_AUTH,
                    workspace: &expected_workspace,
                    title: "Relay task (ai.code)",
                    text,
                    model: model.as_ref(),
                    permissions: None,
                    receipt_session,
                },
            )
            .await;
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    });
    let mut plugin = Plugin::spawn(&log).await;
    plugin
        .ok(
            "handshake",
            json!({"protocolVersion":1,"hostVersion":"0.1.0"}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId":"native","config":{"tool":"opencode","path":opencode_exe},"timeoutSeconds":5}),
        )
        .await;
    let call = |params| execute("native", CODE, params);
    for params in [
        json!({}),
        json!({"prompt": ""}),
        json!({"prompt": " \n"}),
        json!({"prompt": null}),
        json!({"prompt":"x".repeat(64 * 1024 + 1)}),
    ] {
        let mut params = params;
        params["workspaceDir"] = json!(workspace);
        let error = plugin.call("execute", call(params)).await.unwrap_err();
        assert_eq!(error.code, -32000);
        assert!(error.message.contains("prompt"), "{error:?}");
    }
    assert!(plugin
        .call("execute", call(json!({"prompt":"x"})))
        .await
        .is_err());
    let bad = json!("relative");
    assert!(plugin
        .call("execute", call(json!({"prompt":"x","workspaceDir":bad})))
        .await
        .is_err());
    let result = plugin
        .ok(
            "execute",
            call(json!({"prompt":"  update the test  ","workspaceDir":workspace,"model":"test/fixtures/chat"})),
        )
        .await;
    assert_eq!(
        result["output"],
        json!({"tool":"opencode","workspaceDir":workspace,"sessionId":"ses_fixture","messageId":"msg_fixture","status":"dispatched"})
    );
    assert_eq!(
        log_entries(&log)
            .iter()
            .find_map(|entry| entry["path"].as_str())
            .expect("registry CLI launch"),
        bin.to_str().unwrap()
    );
    let error = plugin
        .call(
            "execute",
            call(json!({"prompt":"retry check","workspaceDir":workspace})),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, -32002);
    assert!(error.message.contains("ses_fixture"));
    tokio::time::timeout(Duration::from_secs(2), native)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn ai_code_starts_and_dispatches_native_claude_without_adapter() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("agent.log");
    let bin = directory.path().join("bin");
    let claude_exe = claude_launcher(directory.path(), &log);
    let workspace = project(directory.path(), "project space");

    let mut plugin = Plugin::spawn(&log).await;
    plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "claude", "config": {"tool": "claude-code", "path": claude_exe}, "timeoutSeconds": 5}),
        )
        .await;

    let result = plugin
        .ok(
            "execute",
            execute(
                "claude",
                CODE,
                json!({"prompt": "  update the test  ", "workspaceDir": workspace, "model": "sonnet-fixture"}),
            ),
        )
        .await;
    assert_eq!(
        result["output"],
        json!({
            "tool": "claude-code",
            "workspaceDir": workspace,
            "sessionId": "7c5dcf5d",
            "status": "dispatched",
        })
    );
    let result = plugin
        .ok(
            "execute",
            execute(
                "claude",
                CODE,
                json!({"prompt": "follow up", "workspaceDir": workspace}),
            ),
        )
        .await;
    assert_eq!(result["output"]["sessionId"], "7c5dcf5d");

    let entries = log_entries(&log);
    assert_eq!(entries.len(), 2);
    for entry in &entries {
        assert_eq!(entry["cli"], "claude");
        assert_eq!(entry["cwd"], workspace);
        assert_eq!(
            entry["env"]["PATH"].as_str().unwrap(),
            bin.to_str().unwrap()
        );
        assert_guarded_args(entry, &["--bg"]);
    }
    assert_eq!(
        entries[0]["args"],
        json!([
            "--bg",
            "--model",
            "sonnet-fixture",
            "--",
            "  update the test  "
        ])
    );
    assert_eq!(entries[1]["args"], json!(["--bg", "--", "follow up"]));
}

async fn serve_codex(stream: UnixStream, events: &mut Vec<Value>) {
    let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
    while let Some(message) = socket.next().await {
        let message = match message {
            Ok(message) => message,
            Err(_) => break,
        };
        let text = match message {
            WsMessage::Text(text) => text,
            WsMessage::Close(_) => break,
            WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
            _ => panic!("unexpected WebSocket frame"),
        };
        let packet: Value = serde_json::from_str::<Value>(&text).unwrap();
        let method = packet["method"]
            .as_str()
            .expect("Relay must not answer native approval requests");
        events.push(json!({
            "method": method,
            "params": packet.get("params").cloned().unwrap_or(Value::Null),
        }));
        let Some(id) = packet.get("id").cloned() else {
            continue;
        };
        let result = match method {
            "initialize" => json!({"userAgent": "fixture"}),
            "model/list" => json!({
                "data": [{"model": "gpt-5", "displayName": "GPT-5", "hidden": false}],
                "nextCursor": null,
            }),
            "thread/start" => json!({"thread": {"id": "thread_fixture"}}),
            "turn/start" => {
                let request = json!({
                    "method":"item/fileChange/requestApproval", "id":99,
                    "params":{"threadId":"thread_fixture","turnId":"turn_fixture","itemId":"item_fixture"}
                });
                socket
                    .send(WsMessage::Text(request.to_string().into()))
                    .await
                    .unwrap();
                json!({"turn": {"id": "turn_fixture", "status": "inProgress"}})
            }
            other => panic!("unexpected Codex method {other}"),
        };
        let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
        socket
            .send(WsMessage::Text(reply.to_string().into()))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn ai_code_starts_and_dispatches_native_codex_without_adapter() {
    // macOS limits Unix socket paths; the default temp directory is too long.
    let directory = tempfile::Builder::new()
        .prefix("relay-ai-")
        .tempdir_in("/tmp")
        .unwrap();
    // Native Codex uses only the running App Server socket: no executable is spawned.
    let executable = directory.path().join("bin").join("codex");
    assert!(!executable.exists());
    let workspace = project(directory.path(), "project space");
    let socket = directory
        .path()
        .join(".codex/app-server-control/app-server-control.sock");
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let log = directory.path().join("agent.log");

    let mut plugin = Plugin::spawn(&log).await;
    plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    // Saved instance starts before the App Server socket exists.
    plugin
        .ok(
            "start",
            json!({"instanceId": "codex", "config": {"tool": "codex", "path": executable}, "timeoutSeconds": 5}),
        )
        .await;
    let listener = UnixListener::bind(&socket).unwrap();
    let server = tokio::spawn(async move {
        let mut events = Vec::new();
        let (stream, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
            .await
            .unwrap()
            .unwrap();
        serve_codex(stream, &mut events).await;
        events
    });
    let result = plugin
        .ok(
            "execute",
            execute(
                "codex",
                CODE,
                json!({"prompt": "  update the test  ", "workspaceDir": workspace, "model": "gpt-5"}),
            ),
        )
        .await;
    assert_eq!(
        result["output"],
        json!({
            "tool": "codex",
            "workspaceDir": workspace,
            "sessionId": "thread_fixture",
            "turnId": "turn_fixture",
            "status": "dispatched",
        })
    );

    let events = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    let methods: Vec<&str> = events
        .iter()
        .map(|event| event["method"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        vec!["initialize", "initialized", "thread/start", "turn/start"]
    );
    let thread = events
        .iter()
        .find(|event| event["method"] == "thread/start")
        .unwrap();
    assert_eq!(
        thread["params"],
        json!({"cwd": workspace, "model": "gpt-5"})
    );
    let turn = events
        .iter()
        .find(|event| event["method"] == "turn/start")
        .unwrap();
    assert_eq!(turn["params"]["threadId"], "thread_fixture");
    assert_eq!(
        turn["params"]["input"],
        json!([{"type": "text", "text": "  update the test  ", "text_elements": []}])
    );
}

#[tokio::test]
async fn ai_prompt_codex_requires_isolated_tools_and_completes_turn() {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("agent.log");
    let exe = codex_stdio_fixture(directory.path(), &log, true, "completed", false, None, None);
    let workspace = project(directory.path(), "project space");
    let mut plugin = Plugin::spawn_proxied(&log).await;
    plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "codex", "config": {"tool": "codex", "path": exe}, "timeoutSeconds": 5}),
        )
        .await;

    // Options use a private stdio App Server without experimentalApi.
    let models = plugin.ok("options", options("codex", "models")).await;
    assert_eq!(models, json!([{"label": "GPT-5", "value": "gpt-5"}]));
    let entries = log_entries(&log);
    assert_eq!(
        entries[0]["args"],
        json!(["app-server", "--listen", "stdio://"])
    );
    assert_proxy(&entries[0]);
    assert_ephemeral_cwd(
        entries[0]["cwd"].as_str().unwrap(),
        Some(workspace.as_str()),
        directory.path(),
    );
    let init = entries
        .iter()
        .find_map(|entry| {
            (entry["request"]["method"] == "initialize").then(|| &entry["request"]["params"])
        })
        .unwrap();
    assert!(init["clientInfo"].is_object());
    assert!(init.get("capabilities").is_none());
    let list = entries
        .iter()
        .find_map(|entry| {
            (entry["request"]["method"] == "model/list").then(|| &entry["request"]["params"])
        })
        .unwrap();
    assert_eq!(list, &json!({"includeHidden": false, "limit": 20}));
    std::fs::write(&log, "").unwrap();

    let output = plugin
        .ok(
            "execute",
            execute(
                "codex",
                PROMPT,
                json!({"model": "gpt-5", "prompt": "hello", "workspaceDir": workspace}),
            ),
        )
        .await;
    assert_eq!(
        output["output"],
        json!({"text":"Hello world","tool":"codex","model":"gpt-5","provider":"openai","stopReason":null})
    );
    let entries = log_entries(&log);
    let startup = &entries[0];
    assert_eq!(startup["cli"], "codex");
    assert_eq!(
        startup["args"],
        json!(["app-server", "--listen", "stdio://"])
    );
    assert_proxy(startup);
    assert_ephemeral_cwd(
        startup["cwd"].as_str().unwrap(),
        Some(workspace.as_str()),
        directory.path(),
    );
    let requests: Vec<&Value> = entries
        .iter()
        .filter_map(|entry| entry["request"].as_object().map(|_| entry))
        .collect();
    let method = |name: &str| {
        requests
            .iter()
            .find(|entry| entry["request"]["method"] == name)
            .unwrap()["request"]
            .clone()
    };
    assert_eq!(
        method("initialize")["params"]["capabilities"]["experimentalApi"],
        true
    );
    assert_eq!(requests[1]["request"]["method"], "initialized");
    assert!(
        requests[1]["request"]["params"].is_null() || requests[1]["request"]["params"] == json!({}),
        "unexpected initialized packet {}",
        requests[1]["request"]
    );
    assert_eq!(
        method("thread/start")["params"],
        json!({
            "cwd": workspace,
            "isolatedDynamicTools": true,
            "ephemeral": true,
            "environments": [],
            "dynamicTools": [],
            "baseInstructions": "You are a helpful assistant.",
            "developerInstructions": "",
            "sandbox": "read-only",
            "approvalPolicy": "never",
            "model": "gpt-5",
        })
    );
    assert_eq!(
        method("turn/start")["params"],
        json!({
            "threadId": "thread_fixture",
            "input": [{"type": "text", "text": "hello", "text_elements": []}],
        })
    );

    // Without workspaceDir the isolated temp cwd is used for both the CLI and the thread.
    plugin
        .ok(
            "execute",
            execute("codex", PROMPT, json!({"prompt": "again"})),
        )
        .await;
    let entries = log_entries(&log);
    let thread = entries
        .iter()
        .rev()
        .find_map(|entry| {
            (entry["request"]["method"] == "thread/start").then(|| &entry["request"]["params"])
        })
        .unwrap();
    assert_ephemeral_cwd(
        thread["cwd"].as_str().unwrap(),
        Some(workspace.as_str()),
        directory.path(),
    );
    assert!(thread["isolatedDynamicTools"] == true);
    assert!(thread.get("model").is_none());

    // A failed turn completion does not produce a reply.
    codex_stdio_fixture(directory.path(), &log, true, "failed", false, None, None);
    assert!(plugin
        .call(
            "execute",
            execute(
                "codex",
                PROMPT,
                json!({"prompt": "hello", "workspaceDir": workspace})
            ),
        )
        .await
        .is_err());

    // Mixed phases keep only final_answer; reroute updates the reported model.
    codex_stdio_fixture(
        directory.path(),
        &log,
        true,
        "completed",
        true,
        Some("gpt-5-mini"),
        None,
    );
    let output = plugin
        .ok(
            "execute",
            execute(
                "codex",
                PROMPT,
                json!({"model": "gpt-5", "prompt": "hello", "workspaceDir": workspace}),
            ),
        )
        .await;
    assert_eq!(
        output["output"],
        json!({"text":"Hello world","tool":"codex","model":"gpt-5-mini","provider":"openai","stopReason":null})
    );
    let output = plugin
        .ok(
            "execute",
            execute(
                "codex",
                PROMPT,
                json!({"prompt": "hello", "workspaceDir": workspace}),
            ),
        )
        .await;
    assert_eq!(
        output["output"],
        json!({"text":"Hello world","tool":"codex","model":"gpt-5-mini","provider":"openai","stopReason":null})
    );

    // Non-text items are ignored and the turn still completes normally.
    for position in ["before", "after"] {
        codex_stdio_fixture(
            directory.path(),
            &log,
            true,
            "completed",
            false,
            None,
            Some(position),
        );
        let output = plugin
            .ok(
                "execute",
                execute(
                    "codex",
                    PROMPT,
                    json!({"prompt": "hello", "workspaceDir": workspace}),
                ),
            )
            .await;
        assert_eq!(output["output"]["text"], "Hello world");
    }
}
