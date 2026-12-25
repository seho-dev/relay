# ACP plugin

Use `acp.prompt` to get a text reply from a local agent over the Agent Client Protocol (ACP), or `acp.code` to dispatch a coding task to a native project session of OpenCode, Claude Code, or Codex. One plugin process serves every instance.

## Prompt or code

- `acp.prompt`: `"prompt": "Summarize this error"` waits for one ACP turn and returns text in `output.text` for the next workflow step.
- `acp.code`: `"prompt": "Fix this test"` creates a native project session and returns a dispatch receipt (`sessionId`) immediately without waiting for the result. Native tools and permissions apply, so the session can modify files.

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

One instance serves one tool and its executable `PATH`. Both fields are required in the config; the `tool` schema carries the static list, so it is a dropdown before the instance exists. Startup validates the config only: no dependency probe, no authentication or workspace field, and no binary or socket needed until `options` or an action runs.

| Field | Required | Notes |
| :--- | :--- | :--- |
| `tool` | yes | `opencode`, `claude-code`, or `codex`. |
| `path` | yes | User-facing `PATH`: a normal colon-separated list of absolute directories, explicitly assigned to child adapter/native processes. The only executable lookup source; no fallback to relayd's `PATH` or `$HOME`. |

`path` is a literal string, not a shell expression: no `~`, `$PATH`, or expansion in the JSON value. To copy a literal list, run `echo "$PATH"` in a terminal and paste the printed directories.

The instance and action forms follow the shared [form schema contract](../../crates/relay-sdk/docs/wire-protocol.md#form-schemas).

The instance also carries the optional host field `timeoutSeconds`, an integer from 1 to 300, that bounds the `options` and `execute` calls of that instance. It is a host setting that every plugin instance has, so a GUI should render it as the common timeout control of the instance form; there is no extra route for it. Omitted or null means the 120 second default.

```bash
curl -sS -X POST http://127.0.0.1:3000/api/instances \
  -H 'content-type: application/json' \
  -d '{"id":"acp-local","pluginId":"acp","name":"Local ACP","config":{"tool":"opencode","path":"/Users/alice/.opencode/bin:/usr/bin:/bin"},"enabled":true}'
```

No credentials are entered in the instance form. Workspace directories belong to individual action `params`, not to the instance. Earlier experimental instance configs are not supported.

## `acp.prompt` adapters

Executable lookup searches the fixed commands below in the instance's `path` only: colon-separated absolute directories containing executable files. That `path` is explicitly assigned to every adapter and native child process; relayd's `PATH`, `$HOME` fallbacks, and shell expansion are never used.

| `tool` | Command | Install |
| :--- | :--- | :--- |
| `opencode` | `opencode acp` | The local OpenCode build, verified with V2.6.7; see [sst/opencode](https://github.com/sst/opencode). |
| `claude-code` | `claude-agent-acp` | npm package `@agentclientprotocol/claude-agent-acp`; see [agentclientprotocol/claude-agent-acp](https://github.com/agentclientprotocol/claude-agent-acp). That repository lists bun and node as prerequisites. |
| `codex` | `codex-acp` | npm package `@agentclientprotocol/codex-acp`; see [agentclientprotocol/codex-acp](https://github.com/agentclientprotocol/codex-acp). |

Install and sign in to the adapter yourself. The host forwards an allowlisted environment (`PATH`, `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TZ`, `SSL_CERT_FILE`, `SSL_CERT_DIR`); the plugin overrides `PATH` with the instance's `path` for its child processes. API key variables are not forwarded, so an adapter has to work with the login it already has.

`acp.prompt` and the `models` option lookup use these fixed settings:

| `tool` | Fixed settings |
| :--- | :--- |
| `claude-code` | ACP `claudeCode` session options: `tools: []`, `allowDangerouslySkipPermissions: false`, `strictMcpConfig: true`, `persistSession: false`, `settingSources: ["user"]`, `settings: {"disableAllHooks": true}`. Only user setting sources are loaded; managed policies still apply. |
| `codex` | `INITIAL_AGENT_MODE=read-only` and per-call `CODEX_CONFIG` with `approval_policy: on-request`, `approvals_reviewer: user`, `sandbox_mode: read-only`, and `projects["<canonical workspace>"] = {"trust_level": "untrusted"}` when a workspace is set, to prevent adapter startup auto-trust. |
| `opencode` | `OPENCODE_DB=:memory:`, `OPENCODE_DISABLE_PROJECT_CONFIG=1`, `OPENCODE_DISABLE_CLAUDE_CODE=1`, and a policy denying every `tool.use`. |

These are ACP session and adapter settings, not an OS sandbox. They do not suppress all project data or every possible hook: behavior depends on the adapter, its version, and global or managed configuration. They also do not apply to `acp.code`, which uses the native interface and permissions of its tool.

## Options

`POST /api/instances/<id>/options` takes `{"source":"models","formState":{}}` and returns `[{"label":"…","value":"…"}]`. Both `acp.prompt` and `acp.code` use this single `models` source; the instance has to exist and be enabled, and the tool comes from the instance configuration. A `tool` in the form state is ignored.

The `model` selector declares `x-depends-on: ["workspaceDir"]`: options read `formState.workspaceDir`, while action execution reads `params.workspaceDir`. `workspaceDir` is optional in `formState` (omitted = temporary directory); any provided value must be an existing absolute directory, canonicalized with no shell `~` expansion, and invalid input errors.

`models` starts the ACP adapter from the instance's `path` once to read its catalog via `session/options` or `session/new` and never sends a prompt. A missing adapter fails this options request; it is not an execution dependency for `acp.code`, which can omit `model` or take a native model ID. An adapter that reports nothing yields `[]`.

```bash
curl -sS -X POST http://127.0.0.1:3000/api/instances/acp-local/options \
  -H 'content-type: application/json' \
  -d '{"source":"models","formState":{"workspaceDir":"/Users/alice/projects/app"}}'
```

```json
[{"label":"Claude Sonnet 4","value":"anthropic/claude-sonnet-4"}]
```

Pass the raw `value` of a model option as the `model` parameter. The adapter list may differ from native availability: native OpenCode and Codex validate an explicit `model` against their native catalog only at dispatch.

## Actions

Both actions require a nonblank `prompt` of at most 64 KiB; `model` is optional and limited to 512 bytes. `workspaceDir` is optional for `acp.prompt` and required for `acp.code`; when provided it must be an existing absolute directory, canonicalized with no shell `~` expansion. The plugin provides no triggers or quick actions.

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
- `workspaceDir` is optional: omit it to use a fresh temporary directory as the ACP `cwd`, or pass an existing absolute directory to give the agent project context. The adapter process still runs in a temporary working directory; this does not change its tool permissions.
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
{"tool":"opencode","workspaceDir":"/Users/alice/projects/app","sessionId":"ses_example","messageId":"msg_example","status":"dispatched"}
```

```json
{"tool":"claude-code","workspaceDir":"/Users/alice/projects/app","sessionId":"7c5dcf5d","status":"dispatched"}
```

```json
{"tool":"codex","workspaceDir":"/Users/alice/projects/app","sessionId":"…","turnId":"…","status":"dispatched"}
```

| Field | Meaning |
| :--- | :--- |
| `tool` | The tool of the instance. |
| `workspaceDir` | The canonical workspace directory. |
| `sessionId` | OpenCode session, Claude Code background session, or Codex thread. |
| `messageId` | OpenCode only: the queued user message. |
| `turnId` | Codex only: the initial turn. |
| `status` | `dispatched`: the tool accepted the prompt and continues the work itself. |

**OpenCode** uses the [V2 shared background service](https://opencode.ai/v2/docs/cli#background-service) over native HTTP. The plugin resolves `opencode` from the instance's `path` and finds the running service through `opencode debug paths state` and the registered `service.json`, connects only to a literal loopback HTTP address, and uses the registered credential without logging or storing it. It does not start the service or open its database. Relay must run as the same user and use the same OpenCode state directory. ⚠️ The [OpenCode V2 session HTTP API](https://opencode.ai/v2/docs/api) is experimental; its contract was checked against V2.6.7. Open the session on the same service to review its work, answer permission requests, or send follow-up messages.

**Claude Code** uses a version with [background sessions](https://code.claude.com/docs/en/agent-view.md#dispatch-an-agent-from-your-shell). Relay resolves `claude` from the instance's `path` and runs `claude --bg [--model <id>] -- <prompt>` in `workspaceDir` and returns the short ID from the background receipt. Open it with `claude attach <sessionId>` or find it in `claude agents`. Accept workspace trust in Claude Code before dispatching. The positional prompt can appear in the process list; keep secrets out of it. `model` accepts a native model ID; the optional `claude-agent-acp` adapter from the instance's `path` supplies `models` choices but is not needed to dispatch.

**Codex** uses the [App Server](https://learn.chatgpt.com/docs/app-server) on the default Unix socket, `$HOME/.codex/app-server-control/app-server-control.sock`. The instance `path` is required by the schema, but this socket branch neither resolves `codex` nor passes `path` to the existing server: an external operator starts the server with `codex app-server --listen unix://` in a separate terminal (⚠️ upstream docs mark the App Server listening transport experimental), and Relay and the native client must use that same server and OS user. The `codex` commands below are for the operator's native client: connect with `codex --remote unix:// agents` or open the specific thread with `codex --remote unix:// resume <sessionId>`. An explicit `model` must be in the App Server's `model/list` catalog. Relay does not respond to approval requests. Some managed approvals require a compatible native client to be connected when they are requested.

- `dispatched` means only that the tool accepted the prompt. The agent keeps working in its native session after Relay returns.
- Relay adds no handoff gate: following workflow steps can advance immediately after dispatch. `acp.code` does not wait for or collect a final reply, native output, or review.
- `timeoutSeconds` bounds the model lookup and the dispatch call (discovery, session creation, prompt submission, acknowledgement) only. It does not bound the native turn or its approvals after the acknowledgement.
- An ambiguous or lost acknowledgement is recorded as `unknown`, and nothing is retried. Inspect the native session before acting again.
- `workspaceDir` is required in `acp.code` params and picks the project, not the boundaries of file access. No OS sandbox is added.

An `acp.code` step can use the same OpenCode instance as `acp.prompt`:

```json
{"id":"code","instanceId":"acp-local","actionId":"acp.code","params":{"workspaceDir":"/Users/alice/projects/app","prompt":"Add tests for the CSV parser"}}
```

## `acp.prompt` session and transport

- The plugin speaks stable ACP v1 with the official Rust crate [`agent-client-protocol` 5.10.0](https://crates.io/crates/agent-client-protocol/5.10.0): it starts the adapter as a plain Tokio-owned child process and uses the typed SDK `Client` on `ByteStreams`.
- A prompt runs `initialize`, `session/new`, the model selection, then `session/prompt`. The model is selected from the advertised `configOptions` model catalog with `session/set_config_option`.
- Model discovery is the exception: it reads `session/options` when the agent advertises it and opens a session with `session/new` otherwise. It never prompts.
- The adapter process runs in a fresh temporary working directory. `workspaceDir` on `acp.prompt`, or `formState.workspaceDir` for `models`, is passed as `cwd` to ACP `session/new` / `session/options` to give the agent project context, not to change its tool permissions; when omitted, that `cwd` is the temporary directory. No shell `~` expansion is performed.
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

🔒 Only use trusted executables, projects, and workflow inputs. Relay adds no OS sandbox: an ACP adapter runs as your user, and `acp.code` runs under the native tool's own permissions. `workspaceDir` selects the project, not the boundaries of file access. ACP guards limit what the adapter loads or may run, but cannot compensate for untrusted projects or global/managed tool configuration. Review native tool permissions before enabling a code workflow.

- The tool of an instance is one of three fixed ids. Executable lookup uses only those fixed commands in the instance's `path` (colon-separated absolute directories, executable files), explicitly assigned to child processes; put only trusted directories in `path`.
- `acp.prompt` starts its adapter in an empty temporary directory and passes any `workspaceDir` only as ACP `session/new` / `session/options` `cwd`; ACP permission requests are rejected, and the settings above scope the adapter session, not the OS. `acp.code` uses the `workspaceDir` from action params with the native configuration of the tool.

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
