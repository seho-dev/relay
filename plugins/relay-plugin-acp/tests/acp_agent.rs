//! The ACP plugin end to end: the real plugin binary over the Relay wire
//! protocol, driving a fake local ACP agent over stdio.
//!
//! The plugin child gets a fixed environment, so the fake agent is found on
//! its `PATH` without touching the environment of the test process.

use futures_util::{SinkExt, StreamExt};
use relay_sdk::{read_message, write_message, Message, RpcError};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// The plugin binary and the fake agent binary.
fn binaries() -> (PathBuf, PathBuf) {
    let output = std::process::Command::new(env!("CARGO"))
        .args([
            "build",
            "-p",
            "relay-plugin-acp",
            "--bin",
            "relay-plugin-acp",
            "--example",
            "fake_acp_agent",
            "--message-format=json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let artifacts: Vec<(String, PathBuf)> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|artifact| {
            let name = artifact["target"]["name"].as_str()?.replace('-', "_");
            let executable = artifact["executable"].as_str()?;
            Some((name, PathBuf::from(executable)))
        })
        .collect();
    let path = |name: &str| {
        artifacts
            .iter()
            .find(|(found, _)| found == name)
            .map(|(_, path)| path.clone())
            .unwrap_or_else(|| panic!("{name} was not built"))
    };
    (path("relay_plugin_acp"), path("fake_acp_agent"))
}

/// A plugin child process speaking the Relay wire protocol.
struct Plugin {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Plugin {
    async fn spawn(binary: &Path, path: &Path, log: &Path) -> Self {
        let mut child = Command::new(binary)
            .env_clear()
            .env("PATH", path)
            .env("HOME", log.parent().expect("fixture log parent"))
            .env("RELAY_ACP_FAKE_LOG", log)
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
        }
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

    async fn ok(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params).await.unwrap()
    }
}

fn options(instance: &str, source: &str) -> Value {
    json!({"instanceId": instance, "source": source, "formState": {}})
}

fn execute(instance: &str, params: Value) -> Value {
    json!({
        "executionId": "execution-1",
        "instanceId": instance,
        "instanceConfig": {},
        "actionId": "acp.prompt",
        "params": params,
        "artifacts": [],
    })
}

fn execute_code(instance: &str, params: Value) -> Value {
    let mut request = execute(instance, params);
    request["actionId"] = json!("acp.code");
    request
}

fn values(options: &Value) -> Vec<&str> {
    options
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["value"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn acp_plugin_drives_a_local_agent_over_stdio() {
    let directory = tempfile::tempdir().unwrap();
    let (plugin_binary, agent_binary) = binaries();
    let bin = directory.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for tool in ["opencode", "codex-acp", "claude-agent-acp"] {
        std::os::unix::fs::symlink(&agent_binary, bin.join(tool)).unwrap();
    }
    let log = directory.path().join("agent.log");

    let mut plugin = Plugin::spawn(&plugin_binary, &bin, &log).await;
    let manifest = plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    assert_eq!(manifest["id"], "acp");
    assert_eq!(manifest["hostVersion"], "^0.1");
    assert_eq!(manifest["actions"][0]["id"], "acp.prompt");
    // The tool is part of the instance configuration, not of the action.
    assert_eq!(manifest["configSchema"]["required"], json!(["tool"]));
    let mut tools: Vec<&str> = manifest["configSchema"]["properties"]["tool"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool.as_str().unwrap())
        .collect();
    tools.sort();
    assert_eq!(tools, vec!["claude-code", "codex", "opencode"]);
    let action = &manifest["actions"][0]["schema"]["properties"];
    assert!(action.get("tool").is_none());
    assert!(action.get("model").is_some());

    // Every instance names its own tool.
    plugin
        .ok(
            "start",
            json!({"instanceId": "acp-opencode", "config": {"tool": "opencode"}}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "acp-codex", "config": {"tool": "codex"}}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "acp-claude", "config": {"tool": "claude-code"}}),
        )
        .await;
    // An instance without a tool is refused.
    assert!(plugin
        .call("start", json!({"instanceId": "acp-empty", "config": {}}))
        .await
        .is_err());

    // The catalog follows the instance, not the request.
    let models = plugin
        .ok("options", options("acp-opencode", "models"))
        .await;
    assert_eq!(
        values(&models),
        vec![
            "anthropic/claude-sonnet-4",
            "openai/gpt-5",
            "opencode/grok-code"
        ]
    );
    assert_eq!(models[0]["label"], "Claude Sonnet 4");
    let codex = plugin.ok("options", options("acp-codex", "models")).await;
    assert_eq!(values(&codex), vec!["gpt-5-codex", "gpt-5-mini"]);
    let claude = plugin.ok("options", options("acp-claude", "models")).await;
    assert_eq!(
        values(&claude),
        vec!["claude-sonnet-4-5", "claude-opus-4-1"]
    );
    // The provider query and the tool list are gone.
    assert!(plugin
        .call("options", options("acp-opencode", "providers"))
        .await
        .is_err());
    assert!(plugin
        .call("options", options("acp-opencode", "tools"))
        .await
        .is_err());
    // A tool of another instance in the form state is ignored.
    let overridden = plugin
        .ok(
            "options",
            json!({"instanceId": "acp-opencode", "source": "models", "formState": {"tool": "codex"}}),
        )
        .await;
    assert_eq!(
        values(&overridden),
        vec![
            "anthropic/claude-sonnet-4",
            "openai/gpt-5",
            "opencode/grok-code"
        ]
    );

    // A prompt runs one turn on the chosen model and keeps the reply text only.
    let params = json!({"model": "openai/gpt-5", "prompt": "hello"});
    let output = plugin.ok("execute", execute("acp-opencode", params)).await;
    assert_eq!(output["output"]["text"], "Hello world");
    assert_eq!(output["output"]["tool"], "opencode");
    assert_eq!(output["output"]["model"], "openai/gpt-5");
    assert_eq!(output["output"]["provider"], "openai");
    assert_eq!(output["output"]["stopReason"], "end_turn");

    // Every adapter selects its model with `session/set_config_option`; only
    // OpenCode model IDs carry a provider prefix.
    let params = json!({"model": "gpt-5-codex", "prompt": "hello"});
    let output = plugin.ok("execute", execute("acp-codex", params)).await;
    assert_eq!(output["output"]["text"], "Hello world");
    assert_eq!(output["output"]["model"], "gpt-5-codex");
    assert_eq!(output["output"]["provider"], Value::Null);

    // An unknown model fails before any prompt.
    let params = json!({"model": "nope/nope", "prompt": "hello"});
    assert!(plugin
        .call("execute", execute("acp-opencode", params))
        .await
        .is_err());
    // The tool belongs to the instance, not to the action.
    let params = json!({"tool": "codex", "prompt": "hello"});
    assert!(plugin
        .call("execute", execute("acp-opencode", params))
        .await
        .is_err());

    // The deadline of the instance bounds the agent call as well.
    plugin
        .ok(
            "start",
            json!({"instanceId": "acp-short", "config": {"tool": "opencode"}, "timeoutSeconds": 1}),
        )
        .await;
    let params = json!({"prompt": "hang"});
    let started = std::time::Instant::now();
    assert!(plugin
        .call("execute", execute("acp-short", params))
        .await
        .is_err());
    // The instance deadline expires well before the fixture replies.
    assert!(started.elapsed() < std::time::Duration::from_secs(3));

    // The exchange: one session per call, a prompt only for a prompt.
    let entries: Vec<Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let request = |method: &str| {
        entries
            .iter()
            .find(|entry| entry["method"] == method)
            .expect("requested")
    };
    let methods: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry["method"].as_str())
        .collect();
    let sessions: Vec<String> = methods
        .split(|method| *method == "initialize")
        .skip(1)
        .map(|session| session.join(" "))
        .collect();
    // The Claude adapter answers `session/options` and no lookup prompts.
    assert_eq!(sessions.join(" | "), "session/new | session/new | session/options | session/new | session/new session/set_config_option session/prompt | session/new session/set_config_option session/prompt | session/new | session/new session/prompt");
    assert_eq!(
        request("session/set_config_option")["params"]["configId"],
        "model"
    );
    assert_eq!(
        request("session/set_config_option")["params"]["value"],
        "openai/gpt-5"
    );
    assert_eq!(
        request("session/prompt")["params"]["prompt"][0]["text"],
        "hello"
    );
    assert_eq!(
        entries
            .iter()
            .filter(|entry| entry["method"] == "session/set_config_option")
            .count(),
        2
    );
    // The agent asked for permission and the plugin did not allow it.
    let verdict = entries
        .iter()
        .find_map(|entry| entry["permission"].as_str())
        .expect("answered");
    assert!(
        verdict == "rejected" || verdict == "cancelled",
        "unexpected permission outcome {verdict}"
    );

    // The adapter of the instance has to be on PATH.
    let solo = directory.path().join("solo");
    std::fs::create_dir_all(&solo).unwrap();
    std::os::unix::fs::symlink(&agent_binary, solo.join("opencode")).unwrap();
    let mut solo = Plugin::spawn(&plugin_binary, &solo, &log).await;
    solo.ok(
        "handshake",
        json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
    )
    .await;
    // The adapter of the instance has to be on PATH, so the start is refused.
    assert!(solo
        .call(
            "start",
            json!({"instanceId": "acp-codex", "config": {"tool": "codex"}}),
        )
        .await
        .is_err());
}

async fn native_request(listener: &TcpListener) -> (TcpStream, String, Value) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(socket);
    let mut request = String::new();
    reader.read_line(&mut request).await.unwrap();
    let mut line = String::new();
    let mut length = 0;
    let mut authenticated = false;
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
            authenticated = value.trim() == "Basic b3BlbmNvZGU6Zml4dHVyZQ==";
        }
    }
    assert!(authenticated);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap();
    let body = if length == 0 {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    (reader.into_inner(), request, body)
}

async fn native_reply(mut socket: TcpStream, body: Value) {
    let body = body.to_string();
    socket
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn acp_code_validates_and_dispatches_without_waiting_for_a_reply() {
    let directory = tempfile::tempdir().unwrap();
    let (plugin_binary, agent_binary) = binaries();
    std::os::unix::fs::symlink(&agent_binary, directory.path().join("opencode")).unwrap();
    let workspace = directory.path().join("project space");
    std::fs::create_dir(&workspace).unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::fs::write(
        directory.path().join("service.json"),
        json!({"version":"2.6.7","url":format!("http://{}",listener.local_addr().unwrap()),"password":"fixture"}).to_string(),
    )
    .unwrap();
    let expected_workspace = workspace.clone();
    let native =
        tokio::spawn(async move {
            for _ in 0..3 {
                let (socket, request, body) = native_request(&listener).await;
                let mut request = request.split_whitespace();
                assert_eq!(request.next(), Some("GET"));
                let uri =
                    reqwest::Url::parse(&format!("http://fixture{}", request.next().unwrap()))
                        .unwrap();
                assert_eq!(uri.path(), "/api/model");
                assert_eq!(
                    uri.query_pairs()
                        .find(|(key, _)| key == "location[directory]")
                        .unwrap()
                        .1,
                    expected_workspace.to_str().unwrap()
                );
                assert!(body.is_null());
                native_reply(socket, json!({"data":[
                {"id":"fixtures/chat","providerID":"test","name":"Test Chat","enabled":true},
                {"id":"disabled","providerID":"test","name":"Disabled","enabled":false}
            ]})).await;
            }

            for (text, receipt_session, model) in [
                (
                    "  update the test  ",
                    "ses_fixture",
                    Some(json!({"providerID":"test","id":"fixtures/chat"})),
                ),
                ("retry check", "ses_other", None),
            ] {
                let (socket, request, body) = native_request(&listener).await;
                assert_eq!(request, "POST /api/session HTTP/1.1\r\n");
                assert_eq!(body["location"]["directory"], json!(expected_workspace));
                assert!(body.get("permissions").is_none());
                assert_eq!(body.get("model"), model.as_ref());
                native_reply(socket, json!({"data":{"id":"ses_fixture"}})).await;

                let (socket, request, body) = native_request(&listener).await;
                assert_eq!(request, "POST /api/session/ses_fixture/prompt HTTP/1.1\r\n");
                assert_eq!(body["text"], text);
                assert_ne!(body["resume"], false);
                native_reply(
                    socket,
                    json!({"data":{"id":"msg_fixture","sessionID":receipt_session,"type":"user"}}),
                )
                .await;
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err()
            );
        });
    let mut plugin = Plugin::spawn(
        &plugin_binary,
        directory.path(),
        &directory.path().join("agent.log"),
    )
    .await;
    let manifest = plugin
        .ok(
            "handshake",
            json!({"protocolVersion":1,"hostVersion":"0.1.0"}),
        )
        .await;
    let code = manifest["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|action| action["id"] == "acp.code")
        .unwrap();
    assert_eq!(code["schema"]["required"], json!(["prompt"]));
    assert_eq!(
        code["schema"]["properties"]["model"]["x-options-source"],
        "code-models"
    );

    let bad_directory =
        json!({"instanceId":"relative","config":{"tool":"opencode","workspaceDir":"relative"}});
    assert!(plugin.call("start", bad_directory).await.is_err());
    plugin.ok("start", json!({"instanceId":"native","config":{"tool":"opencode","workspaceDir":workspace},"timeoutSeconds":5})).await;
    let call = |params| {
        let mut request = execute("native", params);
        request["actionId"] = json!("acp.code");
        request
    };
    for params in [
        json!({}),
        json!({"prompt": ""}),
        json!({"prompt": " \n"}),
        json!({"prompt": null}),
        json!({"prompt":"x".repeat(64 * 1024 + 1)}),
    ] {
        let error = plugin.call("execute", call(params)).await.unwrap_err();
        assert_eq!(error.code, -32000);
        assert!(error.message.contains("prompt"), "{error:?}");
    }
    assert_eq!(
        plugin.ok("options", options("native", "code-models")).await,
        json!([{"label":"Test Chat","value":"test/fixtures/chat"}])
    );
    let error = plugin
        .call(
            "execute",
            call(json!({"prompt":"update the test","model":"test/disabled"})),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, -32000);
    assert!(error.message.contains("workspace catalog"));
    let result = plugin
        .ok(
            "execute",
            call(json!({"prompt":"  update the test  ","model":"test/fixtures/chat"})),
        )
        .await;
    assert_eq!(
        result["output"],
        json!({"tool":"opencode","workspaceDir":workspace,"sessionId":"ses_fixture","messageId":"msg_fixture","status":"dispatched"})
    );
    let error = plugin
        .call("execute", call(json!({"prompt":"retry check"})))
        .await
        .unwrap_err();
    assert_eq!(error.code, -32002);
    assert!(error.message.contains("ses_fixture"));
    tokio::time::timeout(Duration::from_secs(2), native)
        .await
        .unwrap()
        .unwrap();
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
        let packet: Value = serde_json::from_str(&text).unwrap();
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
async fn acp_code_starts_and_dispatches_native_claude_without_acp_adapter() {
    let directory = tempfile::tempdir().unwrap();
    let (plugin_binary, agent_binary) = binaries();
    let bin = directory.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // Native dispatch only needs the Code CLI, not the ACP adapter.
    std::os::unix::fs::symlink(&agent_binary, bin.join("claude")).unwrap();
    let workspace = directory.path().join("project space");
    std::fs::create_dir(&workspace).unwrap();
    let workspace = workspace
        .canonicalize()
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let log = directory.path().join("agent.log");

    let mut plugin = Plugin::spawn(&plugin_binary, &bin, &log).await;
    plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "claude", "config": {"tool": "claude-code", "workspaceDir": workspace}, "timeoutSeconds": 5}),
        )
        .await;

    let result = plugin
        .ok(
            "execute",
            execute_code(
                "claude",
                json!({"prompt": "  update the test  ", "model": "sonnet-fixture"}),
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
            execute_code("claude", json!({"prompt": "follow up"})),
        )
        .await;
    assert_eq!(result["output"]["sessionId"], "7c5dcf5d");

    let entries: Vec<Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(entries.len(), 2);
    for entry in &entries {
        assert_eq!(entry["cli"], "claude");
        assert_eq!(entry["cwd"], workspace);
        for arg in entry["args"].as_array().unwrap() {
            let arg = arg.as_str().unwrap();
            assert!(
                !arg.contains("dangerously")
                    && !arg.contains("permission")
                    && !arg.contains("approval"),
                "unexpected approval flag {arg}"
            );
        }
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

#[tokio::test]
async fn acp_code_starts_and_dispatches_native_codex_without_acp_adapter() {
    // macOS limits Unix socket paths; the default temp directory is too long.
    let directory = tempfile::Builder::new()
        .prefix("relay-acp-")
        .tempdir_in("/tmp")
        .unwrap();
    let (plugin_binary, agent_binary) = binaries();
    let bin = directory.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // Native dispatch only needs the Code CLI to be present, not the ACP adapter.
    std::os::unix::fs::symlink(&agent_binary, bin.join("codex")).unwrap();
    let workspace = directory.path().join("project space");
    std::fs::create_dir(&workspace).unwrap();
    let workspace = workspace
        .canonicalize()
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let socket = directory
        .path()
        .join(".codex/app-server-control/app-server-control.sock");
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    let server = tokio::spawn(async move {
        let mut events = Vec::new();
        for _ in 0..2 {
            let (stream, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
                .await
                .unwrap()
                .unwrap();
            serve_codex(stream, &mut events).await;
        }
        events
    });
    let log = directory.path().join("agent.log");

    let mut plugin = Plugin::spawn(&plugin_binary, &bin, &log).await;
    plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "codex", "config": {"tool": "codex", "workspaceDir": workspace}, "timeoutSeconds": 5}),
        )
        .await;
    let models = plugin.ok("options", options("codex", "code-models")).await;
    assert_eq!(models, json!([{"label": "GPT-5", "value": "gpt-5"}]));
    let result = plugin
        .ok(
            "execute",
            execute_code(
                "codex",
                json!({"prompt": "  update the test  ", "model": "gpt-5"}),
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
        vec![
            "initialize",
            "initialized",
            "model/list",
            "initialize",
            "initialized",
            "model/list",
            "thread/start",
            "turn/start",
        ]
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
