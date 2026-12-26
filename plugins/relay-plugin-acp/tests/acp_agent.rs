//! The ACP plugin end to end: the real plugin binary over the Relay wire
//! protocol, driving a fake local ACP agent over stdio.
//!
//! The plugin has an empty inherited PATH; instance config locates fake tools.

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
    async fn spawn(binary: &Path, log: &Path) -> Self {
        let mut child = Command::new(binary)
            .env_clear()
            .env("PATH", "")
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
    form_options(instance, source, json!({}))
}

fn form_options(instance: &str, source: &str, form_state: Value) -> Value {
    json!({"instanceId": instance, "source": source, "formState": form_state})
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

fn link_tools(bin: &Path, agent_binary: &Path, names: &[&str]) {
    std::fs::create_dir_all(bin).unwrap();
    for name in names {
        std::os::unix::fs::symlink(agent_binary, bin.join(name)).unwrap();
    }
}

fn project(directory: &Path, name: &str) -> String {
    let path = directory.join(name);
    std::fs::create_dir(&path).unwrap();
    path.canonicalize().unwrap().to_str().unwrap().to_string()
}

fn log_entries(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn last_cwd(log: &Path, method: &str) -> Option<String> {
    log_entries(log)
        .into_iter()
        .rev()
        .find(|entry| entry["method"] == method)
        .and_then(|entry| entry["params"]["cwd"].as_str().map(str::to_string))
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
    let bin = directory.path().join("bin with space");
    link_tools(
        &bin,
        &agent_binary,
        &[
            "custom-opencode:1",
            "custom-codex-acp",
            "custom-claude-agent-acp",
        ],
    );
    let opencode_exe = bin.join("custom-opencode:1");
    let codex_exe = bin.join("custom-codex-acp");
    let claude_exe = bin.join("custom-claude-agent-acp");
    let log = directory.path().join("agent.log");

    let mut plugin = Plugin::spawn(&plugin_binary, &log).await;
    let manifest = plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    assert_eq!(manifest["id"], "acp");
    assert_eq!(manifest["type"], "ai");
    assert_eq!(manifest["hostVersion"], "^0.1");
    assert_eq!(manifest["actions"][0]["id"], "acp.prompt");
    assert_eq!(
        manifest["configSchema"]["required"],
        json!(["tool", "path"])
    );
    let config_props = manifest["configSchema"]["properties"].as_object().unwrap();
    assert_eq!(config_props.len(), 2);
    assert_eq!(
        config_props["path"],
        json!({"type":"string","title":"Executable path","minLength":1,
               "description":"Absolute path to the tool's local executable file."})
    );
    let mut tools: Vec<&str> = config_props["tool"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool.as_str().unwrap())
        .collect();
    tools.sort();
    assert_eq!(tools, vec!["claude-code", "codex", "opencode"]);
    let actions = manifest["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 2);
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
    assert_eq!(actions[0]["schema"]["required"], json!(["prompt"]));
    assert!(actions[1]["schema"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("workspaceDir")));

    plugin
        .ok(
            "start",
            json!({"instanceId": "acp-opencode", "config": {"tool": "opencode", "path": opencode_exe}}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "acp-codex", "config": {"tool": "codex", "path": codex_exe}}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "acp-claude", "config": {"tool": "claude-code", "path": claude_exe}}),
        )
        .await;
    for config in [
        json!({"path": opencode_exe}),
        json!({"tool": "opencode"}),
        json!({"tool": "opencode", "path": ""}),
        json!({"tool": "opencode", "path": "relative/opencode"}),
        json!({"tool": "opencode", "path": "bin/opencode"}),
        json!({"tool": "opencode", "path": "/tmp/opencode\0"}),
        json!({"tool": "opencode", "path": [opencode_exe]}),
        json!({"tool": "opencode", "path": opencode_exe, "workspaceDir": directory.path()}),
    ] {
        assert!(plugin
            .call(
                "start",
                json!({"instanceId": "acp-invalid", "config": config})
            )
            .await
            .is_err());
    }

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
            json!({"instanceId": "acp-short", "config": {"tool": "opencode", "path": opencode_exe}, "timeoutSeconds": 1}),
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
    let adapter_paths: Vec<_> = entries
        .iter()
        .filter_map(|entry| entry["env"]["PATH"].as_str())
        .collect();
    assert_eq!(adapter_paths, vec![bin.to_str().unwrap(); sessions.len()]);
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

    // A directory with default-named binaries is not a valid executable path.
    let solo = directory.path().join("solo");
    link_tools(
        &solo,
        &agent_binary,
        &["opencode", "codex-acp", "claude-agent-acp"],
    );
    plugin
        .ok(
            "start",
            json!({"instanceId": "solo-opencode", "config": {"tool": "opencode", "path": solo}}),
        )
        .await;
    assert!(plugin
        .call("options", options("solo-opencode", "models"))
        .await
        .is_err());
    assert!(plugin
        .call(
            "execute",
            execute("solo-opencode", json!({"prompt": "hello"}))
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
    let bin = directory.path().join("bin");
    link_tools(&bin, &agent_binary, &["custom-opencode"]);
    let workspace = project(directory.path(), "project space");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::fs::write(
        directory.path().join("service.json"),
        json!({"version":"2.6.7","url":format!("http://{}",listener.local_addr().unwrap()),"password":"fixture"}).to_string(),
    )
    .unwrap();
    let expected_workspace = workspace.clone();
    let native =
        tokio::spawn(async move {
            for _ in 0..2 {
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
                    expected_workspace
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
    let log = directory.path().join("agent.log");
    let mut plugin = Plugin::spawn(&plugin_binary, &log).await;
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
    assert!(code["schema"]["required"]
        .as_array()
        .unwrap()
        .contains(&json!("workspaceDir")));
    assert_eq!(
        code["schema"]["properties"]["model"]["x-options-source"],
        "models"
    );

    plugin
        .ok(
            "start",
            json!({"instanceId":"native","config":{"tool":"opencode","path":bin.join("custom-opencode")},"timeoutSeconds":5}),
        )
        .await;
    let call = |params| execute_code("native", params);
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
    // The dropdown uses `models` (ACP adapter) with the workspace, not native.
    assert_eq!(
        values(
            &plugin
                .ok(
                    "options",
                    form_options("native", "models", json!({"workspaceDir": workspace})),
                )
                .await
        ),
        vec![
            "anthropic/claude-sonnet-4",
            "openai/gpt-5",
            "opencode/grok-code"
        ]
    );
    let bad = json!("relative");
    assert!(plugin
        .call(
            "options",
            form_options("native", "models", json!({"workspaceDir": bad})),
        )
        .await
        .is_err());
    assert!(plugin
        .call("execute", call(json!({"prompt":"x","workspaceDir":bad})))
        .await
        .is_err());
    assert!(plugin
        .call("options", options("native", "code-models"))
        .await
        .is_err());
    let error = plugin
        .call(
            "execute",
            call(json!({"prompt":"update the test","workspaceDir":workspace,"model":"test/disabled"})),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, -32000);
    assert!(error.message.contains("workspace catalog"));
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
    // Native dispatch only needs the Code CLI, not the ACP adapter.
    link_tools(&bin, &agent_binary, &["custom-claude"]);
    let workspace = project(directory.path(), "project space");
    let log = directory.path().join("agent.log");

    let mut plugin = Plugin::spawn(&plugin_binary, &log).await;
    plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "claude", "config": {"tool": "claude-code", "path": bin.join("custom-claude")}, "timeoutSeconds": 5}),
        )
        .await;

    let result = plugin
        .ok(
            "execute",
            execute_code(
                "claude",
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
            execute_code(
                "claude",
                json!({"prompt": "follow up", "workspaceDir": workspace}),
            ),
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
        assert_eq!(entry["path"], json!(bin));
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
    let (plugin_binary, _) = binaries();
    // Native Codex uses only the running App Server socket: no executable is spawned.
    let executable = directory.path().join("bin").join("codex");
    assert!(!executable.exists());
    let workspace = project(directory.path(), "project space");
    let socket = directory
        .path()
        .join(".codex/app-server-control/app-server-control.sock");
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let log = directory.path().join("agent.log");

    let mut plugin = Plugin::spawn(&plugin_binary, &log).await;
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
    assert!(plugin
        .call("options", options("codex", "models"))
        .await
        .is_err());
    assert!(plugin
        .call("options", options("codex", "code-models"))
        .await
        .is_err());
    let result = plugin
        .ok(
            "execute",
            execute_code(
                "codex",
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
        vec![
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

#[tokio::test]
async fn acp_prompt_workspace_dir_drives_acp_sessions() {
    let directory = tempfile::tempdir().unwrap();
    let (plugin_binary, agent_binary) = binaries();
    let bin = directory.path().join("bin");
    link_tools(
        &bin,
        &agent_binary,
        &["opencode", "codex-acp", "claude-agent-acp"],
    );
    let first = project(directory.path(), "project one");
    let second = project(directory.path(), "project two");
    let log = directory.path().join("agent.log");

    let mut plugin = Plugin::spawn(&plugin_binary, &log).await;
    plugin
        .ok(
            "handshake",
            json!({"protocolVersion": 1, "hostVersion": "0.1.0"}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "opencode", "config": {"tool": "opencode", "path": bin.join("opencode")}}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "claude", "config": {"tool": "claude-code", "path": bin.join("claude-agent-acp")}}),
        )
        .await;
    plugin
        .ok(
            "start",
            json!({"instanceId": "codex", "config": {"tool": "codex", "path": bin.join("codex-acp")}}),
        )
        .await;
    assert_eq!(
        values(&plugin.ok("options", options("opencode", "models")).await),
        vec![
            "anthropic/claude-sonnet-4",
            "openai/gpt-5",
            "opencode/grok-code"
        ]
    );
    assert!(Path::new(&last_cwd(&log, "session/new").unwrap()).is_absolute());

    // One instance acts on two projects; `session/new` carries the canonical path.
    assert_eq!(
        values(
            &plugin
                .ok(
                    "options",
                    form_options("opencode", "models", json!({"workspaceDir": first})),
                )
                .await
        ),
        vec![
            "anthropic/claude-sonnet-4",
            "openai/gpt-5",
            "opencode/grok-code"
        ]
    );
    assert_eq!(
        last_cwd(&log, "session/new").as_deref(),
        Some(first.as_str())
    );
    for workspace in [&first, &second] {
        let output = plugin
            .ok(
                "execute",
                execute(
                    "opencode",
                    json!({"model": "openai/gpt-5", "prompt": "hello", "workspaceDir": workspace}),
                ),
            )
            .await;
        assert_eq!(output["output"]["text"], "Hello world");
        assert_eq!(
            last_cwd(&log, "session/new").as_deref(),
            Some(workspace.as_str())
        );
    }
    // `session/options` is used when the agent advertises it.
    assert_eq!(
        values(
            &plugin
                .ok(
                    "options",
                    form_options("claude", "models", json!({"workspaceDir": second})),
                )
                .await
        ),
        vec!["claude-sonnet-4-5", "claude-opus-4-1"]
    );
    assert_eq!(
        last_cwd(&log, "session/options").as_deref(),
        Some(second.as_str())
    );
    let entries = log_entries(&log);
    let claude_options = entries
        .iter()
        .find(|entry| entry["method"] == "session/options")
        .expect("session/options");
    let claude_options = &claude_options["params"]["_meta"]["claudeCode"]["options"];
    assert_eq!(claude_options["settingSources"], json!(["user"]));
    assert_eq!(claude_options["settings"]["disableAllHooks"], json!(true));
    assert_eq!(claude_options["tools"], json!([]));

    // Codex ACP config pins the selected workspace to untrusted on startup.
    assert_eq!(
        values(
            &plugin
                .ok(
                    "options",
                    form_options("codex", "models", json!({"workspaceDir": first})),
                )
                .await
        ),
        vec!["gpt-5-codex", "gpt-5-mini"]
    );
    let entries = log_entries(&log);
    let config: Value = serde_json::from_str(
        entries
            .iter()
            .find_map(|entry| entry["env"]["CODEX_CONFIG"].as_str())
            .expect("codex startup env"),
    )
    .unwrap();
    assert_eq!(
        config["projects"][first.as_str()]["trust_level"],
        "untrusted"
    );
    assert!(entries
        .iter()
        .any(|entry| entry["env"]["OPENCODE_DISABLE_CLAUDE_CODE"] == "1"));
    assert!(plugin
        .call(
            "options",
            form_options("opencode", "models", json!({"workspaceDir": "relative"})),
        )
        .await
        .is_err());
    assert!(plugin
        .call(
            "execute",
            execute(
                "opencode",
                json!({"prompt": "hello", "workspaceDir": "relative"})
            ),
        )
        .await
        .is_err());
}
