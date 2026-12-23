# ACP plugin

Use `acp.prompt` to get a text reply from a local agent over the Agent Client Protocol (ACP), or `acp.code` to dispatch a coding task to a native project session of OpenCode, Claude Code, or Codex. One plugin process serves every instance.

## Run locally

From the repository root, build the plugins and then [start the host](../../crates/relayd/README.md) with `RELAY_PLUGIN_DIR` pointing at the workspace plugins. The host scans that directory once at startup, so restart it after the build.

```bash
cargo build --workspace
RELAY_PLUGIN_DIR="$PWD/plugins" cargo run -p relayd
```

`plugin.json` sits next to the sources and points at the workspace target directory:

```json
{"id":"acp","protocolVersion":1,"hostVersion":"^0.1","command":"../../target/debug/relay-plugin-acp"}
```

With a custom Cargo target directory, change `command` to the absolute path of the built executable.

Relay ships no production UI. Everything below goes through the local HTTP API, which is unauthenticated and loopback-only, so only a trusted local caller may use it.

## Configuration

One instance serves one tool, and the tool is part of the instance configuration. The configuration schema carries the static list, so the tool is a dropdown before the instance exists; there is no runtime lookup of the installed tools.

| Field | Required | Notes |
| :--- | :--- | :--- |
| `tool` | yes | `opencode`, `claude-code`, or `codex`. |
| `workspaceDir` | for `acp.code` and `code-models` | An existing absolute directory on the Relay machine; the plugin resolves symlinks before using it. Without it, `acp.code` and `code-models` fail. `acp.prompt` still uses a temporary directory. |

The instance and action forms follow the shared [form schema contract](../../crates/relay-sdk/docs/wire-protocol.md#form-schemas).

The instance also carries the optional host field `timeoutSeconds`, an integer from 1 to 300, that bounds the `options` and `execute` calls of that instance. It is a host setting that every plugin instance has, so a GUI should render it as the common timeout control of the instance form; there is no extra route for it. Omitted or null means the 120 second default.

```bash
curl -sS -X POST http://127.0.0.1:3000/api/instances \
  -H 'content-type: application/json' \
  -d '{"id":"acp-local","pluginId":"acp","name":"Local ACP","config":{"tool":"opencode"},"enabled":true}'
```

An instance with `workspaceDir` starts without the ACP adapter when the native executable of its tool (`opencode`, `claude`, or `codex`) is on `PATH`. Without `workspaceDir`, or when that native executable is missing, the ACP adapter is required. No credentials are entered in the instance form.

An experimental instance that was created earlier needs a manual edit: its configuration was `{}` and its steps carried `tool` in the action parameters. Give the instance a `tool`, drop `tool` from the step parameters, and use one instance per tool.

## `acp.prompt` adapters

| `tool` | Command on `PATH` | Install |
| :--- | :--- | :--- |
| `opencode` | `opencode acp` | The local OpenCode build, verified with V2.6.7; see [sst/opencode](https://github.com/sst/opencode). |
| `claude-code` | `claude-agent-acp` | npm package `@agentclientprotocol/claude-agent-acp`; see [agentclientprotocol/claude-agent-acp](https://github.com/agentclientprotocol/claude-agent-acp). That repository lists bun and node as prerequisites. |
| `codex` | `codex-acp` | npm package `@agentclientprotocol/codex-acp`; see [agentclientprotocol/codex-acp](https://github.com/agentclientprotocol/codex-acp). |

Install and sign in to the adapter yourself. The host forwards an allowlisted environment (`PATH`, `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TZ`, `SSL_CERT_FILE`, `SSL_CERT_DIR`); API key variables are not forwarded, so an adapter has to work with the login it already has.

`acp.prompt` and any ACP adapter lookup (`models`, and `code-models` on `claude-code`) use these fixed settings:

| `tool` | Fixed settings |
| :--- | :--- |
| `claude-code` | Session options with no built-in tools, no permission bypass, a strict MCP configuration, and a nonpersistent session. |
| `codex` | `INITIAL_AGENT_MODE=read-only` and a `CODEX_CONFIG` with `approval_policy: on-request`, `approvals_reviewer: user`, and `sandbox_mode: read-only`. |
| `opencode` | `OPENCODE_DB=:memory:` for a transient database, `OPENCODE_DISABLE_PROJECT_CONFIG=1` for no project configuration, and a policy that denies every tool call. |

Those settings belong to the ACP session and its adapter. They are not an OS sandbox and they do not apply to `acp.code`, which uses the native interface and permissions of its tool.

## Options

`POST /api/instances/<id>/options` takes `{"source":"…","formState":{}}` and returns `[{"label":"…","value":"…"}]`. The instance has to exist and to be enabled, and the tool comes from the instance configuration. A `tool` in the form state is ignored. Neither source sends a prompt.

| Source | Used by | Result |
| :--- | :--- | :--- |
| `models` | `acp.prompt` | Models reported by the instance's ACP adapter. |
| `code-models` | `acp.code` | Models for the instance's tool; requires `workspaceDir`. |

- `models` starts the ACP adapter once to read its catalog, so a missing adapter fails the request. An adapter that reports nothing yields `[]`.
- `code-models` on `opencode` reads enabled models from the running OpenCode V2 service for `workspaceDir`, so the `opencode` executable must be on `PATH`.
- `code-models` on `claude-code` reads the catalog of the local Claude ACP adapter when that adapter is installed and returns `[]` when it is absent.
- `code-models` on `codex` queries `model/list` on the running App Server.

```bash
curl -sS -X POST http://127.0.0.1:3000/api/instances/acp-local/options \
  -H 'content-type: application/json' \
  -d '{"source":"models","formState":{}}'
```

```json
[{"label":"Claude Sonnet 4","value":"anthropic/claude-sonnet-4"}]
```

Pass the raw `value` of a model option as the `model` parameter. `code-models` uses the same request with `"source":"code-models"`.

## Actions

Both actions require a nonblank `prompt` of at most 64 KiB; `model` is optional and limited to 512 bytes. The plugin provides no triggers or quick actions.

| ID | Tools | On success |
| :--- | :--- | :--- |
| `acp.prompt` | OpenCode, Claude Code, Codex over ACP | Returns a text reply after one turn in a fresh ACP session. |
| `acp.code` | OpenCode, Claude Code, Codex native interfaces | Returns a dispatch receipt once the native tool accepts the prompt in a new session. |

### `acp.prompt`

Output document:

```json
{"text":"…","tool":"opencode","model":"anthropic/claude-sonnet-4","provider":"anthropic","stopReason":"end_turn"}
```

| Field | Meaning |
| :--- | :--- |
| `text` | The reply of the agent. |
| `tool` | The adapter of the instance that answered. |
| `model` | The model the agent reported, `null` when it reported none. |
| `provider` | The provider inferred from an OpenCode `provider/model` model ID, `null` for any other tool or model ID. |
| `stopReason` | The stop reason the agent reported. |

- Each prompt opens a fresh ACP session. Listing models never sends a prompt.
- Omit `model` to use the adapter's default.
- A requested model has to be in the catalog of the adapter. An unknown model fails before the agent is prompted.
- The agent has to confirm the selected model. A model that changes during the turn is an error.
- Only a successful turn reaches the workflow: the stop reason has to be `end_turn`, and only the message chunks of the agent become `text`. Reasoning and tool calls are not part of it.
- The reply is limited to 64 KiB of text. A longer answer fails the action instead of being truncated.
- The plugin handles up to four concurrent calls to query models, get replies, or dispatch work. A fifth call fails with `ACP is busy; try again when a request finishes`. Native work continues independently after dispatch.
- Nothing is retried. A host timeout records the action as `unknown`, and an action is never replayed.

### `acp.code`

All three tools support `acp.code`, each through its own native interface. Availability, prerequisites, and output IDs differ per tool. The plugin does not inject tool restrictions, auto-approve, enable yolo, or add an approval gate for `acp.code`: native permissions and approvals apply, and stricter native settings remain the operator's.

Receipts:

```json
{"tool":"opencode","workspaceDir":"/absolute/path/to/project","sessionId":"ses_example","messageId":"msg_example","status":"dispatched"}
```

```json
{"tool":"claude-code","workspaceDir":"/absolute/path/to/project","sessionId":"7c5dcf5d","status":"dispatched"}
```

```json
{"tool":"codex","workspaceDir":"/absolute/path/to/project","sessionId":"…","turnId":"…","status":"dispatched"}
```

| Field | Meaning |
| :--- | :--- |
| `tool` | The tool of the instance. |
| `workspaceDir` | The canonical workspace directory. |
| `sessionId` | OpenCode session, Claude Code background session, or Codex thread. |
| `messageId` | OpenCode only: the queued user message. |
| `turnId` | Codex only: the initial turn. |
| `status` | `dispatched`: the tool accepted the prompt and continues the work itself. |

**OpenCode** uses the [V2 shared background service](https://opencode.ai/v2/docs/cli#background-service) over native HTTP. The plugin finds the running service through `opencode debug paths state` and the registered `service.json`, connects only to a literal loopback HTTP address, and uses the registered credential without logging or storing it. It does not start the service or open its database. Relay must run as the same user and use the same OpenCode state directory. ⚠️ The [OpenCode V2 session HTTP API](https://opencode.ai/v2/docs/api) is experimental; its contract was checked against V2.6.7. Open the session on the same service to review its work, answer permission requests, or send follow-up messages.

**Claude Code** uses a version with [background sessions](https://code.claude.com/docs/en/agent-view.md#dispatch-an-agent-from-your-shell). Relay runs `claude --bg [--model <id>] -- <prompt>` in `workspaceDir` and returns the short ID from the background receipt. Open it with `claude attach <sessionId>` or find it in `claude agents`. Accept workspace trust in Claude Code before dispatching. The positional prompt can appear in the process list; keep secrets out of it. `model` accepts a native model ID; the optional local ACP adapter supplies `code-models` choices but is not needed to dispatch.

**Codex** uses the [App Server](https://learn.chatgpt.com/docs/app-server) on the default Unix socket, `$HOME/.codex/app-server-control/app-server-control.sock`. If it is not already running, start `codex app-server --listen unix://` in a separate terminal. Relay and the native client must use that same server and OS user. Connect with `codex --remote unix:// agents` or open the specific thread with `codex --remote unix:// resume <sessionId>`. `code-models` queries `model/list`, and the selected model must be in that catalog. Relay does not respond to approval requests. Some managed approvals require a compatible native client to be connected when they are requested.

- `dispatched` means only that the tool accepted the prompt. The agent keeps working in its native session after Relay returns.
- Relay adds no handoff gate: following workflow steps can advance immediately after dispatch. `acp.code` does not wait for or collect a final reply, native output, or review.
- `timeoutSeconds` bounds the model lookup and the dispatch call (discovery, session creation, prompt submission, acknowledgement) only. It does not bound the native turn or its approvals after the acknowledgement.
- An ambiguous or lost acknowledgement is recorded as `unknown`, and nothing is retried. Inspect the native session before acting again.
- `workspaceDir` picks the project, not the boundaries of file access. No OS sandbox is added.

Minimal setup for OpenCode; set `tool` to `claude-code` or `codex` for the other two:

```bash
curl -sS -X POST http://127.0.0.1:3000/api/instances \
  -H 'content-type: application/json' \
  -d '{"id":"acp-code","pluginId":"acp","name":"Local code","config":{"tool":"opencode","workspaceDir":"/absolute/path/to/project"},"enabled":true}'
```

```json
{"id":"code","instanceId":"acp-code","actionId":"acp.code","params":{"prompt":"Add tests for the CSV parser"}}
```

## `acp.prompt` session and transport

- The plugin speaks stable ACP v1 with the official Rust crate [`agent-client-protocol` 5.10.0](https://crates.io/crates/agent-client-protocol/5.10.0): it starts the adapter as a plain Tokio-owned child process and uses the typed SDK `Client` on `ByteStreams`.
- A prompt runs `initialize`, `session/new`, the model selection, then `session/prompt`. The model is selected from the advertised `configOptions` model catalog with `session/set_config_option`.
- Model discovery is the exception: it reads `session/options` when the agent advertises it and opens a session with `session/new` otherwise. It never prompts.
- The adapter runs in a fresh temporary working directory, so it has no project context and no repository to look at. Write prompts that stand on their own.
- The plugin answers every session permission request with a rejection. Nothing is granted.
- The stderr of the adapter is discarded and its stdout is read up to 4 MiB.
- The adapter inherits the process group of the plugin process, which the host manages. The host kills that group when it invalidates the plugin; a descendant that detaches from the group is not covered.
- The deadline of the adapter is the `timeoutSeconds` of the instance when it is set, or the 120 second default, shortened by a small margin that leaves room for the cleanup of the subprocess.

## Workflow example

One step prompts the agent, the next one consumes the reply.

```bash
curl -sS -X POST http://127.0.0.1:3000/api/instances \
  -H 'content-type: application/json' \
  -d '{"id":"demo","pluginId":"demo","name":"Demo","config":{"name":"demo","token":"local"},"enabled":true}'

curl -sS -X POST http://127.0.0.1:3000/api/workflows \
  -H 'content-type: application/json' \
  -d '{
    "id":"acp-review",
    "name":"ACP review",
    "steps":[
      {"id":"ask","instanceId":"acp-local","actionId":"acp.prompt",
       "params":{"prompt":"Explain the Rust borrow checker in three sentences."}},
      {"id":"relay","instanceId":"demo","actionId":"demo.consume",
       "params":{"message":"{{ steps.ask.output.text }}"}}
    ]
  }'

curl -sS -X POST http://127.0.0.1:3000/api/workflows/acp-review/run \
  -H 'content-type: application/json' -d '{}'
```

The second step needs a `demo` instance, see the [demo plugin](../relay-plugin-demo/README.md). `demo.consume` echoes its parameters, so the run document shows the reply of the agent under the second step.

The same values have two forms:

- A template addresses a step by its id: `{{ steps.ask.output.text }}` for the ACP step, and `{{ steps.relay.output.message }}` for the step that echoes it.
- The HTTP run document has `steps` as an array of step records, so the same values are `steps[0].output.text` and `steps[1].output.message`.

```bash
curl -sS http://127.0.0.1:3000/api/runs
```

```json
{"steps":[{"id":"ask","output":{"text":"…","tool":"opencode","model":"…","provider":"…","stopReason":"end_turn"}},
          {"id":"relay","output":{"message":"…"}}]}
```

## Limits and safety

🔒 The prompt text goes to the chosen adapter or native tool and to its provider, and Relay persists the prompt in the run document. Keep secrets out of prompts. With `acp.code` on `claude-code`, the prompt is passed to `claude --bg` as a positional argument and can briefly appear in the process list.

🔒 Only use trusted executables, projects, and workflow inputs. Relay adds no OS sandbox: an ACP adapter runs as your user, and `acp.code` runs under the native tool's own permissions. `workspaceDir` selects the project, not the boundaries of file access. Review native tool permissions before enabling a code workflow.

- The tool of an instance is one of three fixed ids. The plugin resolves the executable from `PATH`; no shell command and no executable path ever comes from the API.
- `acp.prompt` starts its adapter in an empty temporary directory. `acp.code` uses the configured `workspaceDir` with the native configuration of the tool.

## Reference

- [SDK quickstart](../../crates/relay-sdk/README.md): build and load a plugin.
- [Form schemas](../../crates/relay-sdk/docs/wire-protocol.md#form-schemas): the schema subset for plugin forms.
- [Wire protocol](../../crates/relay-sdk/docs/wire-protocol.md): the published contract.
- [Host API](../../crates/relayd/README.md): configuration, workflow, and run endpoints.

## Verification

```bash
cargo check -p relay-plugin-acp
cargo test -p relay-plugin-acp
```

The integration tests drive the real plugin with a fake ACP adapter, OpenCode HTTP service, Claude Code launcher, and Codex Unix-socket App Server. They cover dispatch acknowledgement and do not run real model turns or verify native approval UI behavior. ⚠️ The native interfaces are version-dependent.
