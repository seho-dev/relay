# AI plugin

Run OpenCode, Claude Code, or Codex through their native CLI and local services. Install the tools and sign in as the same OS user who runs `relayd`. No ACP adapter is required.

## Setup

```sh
cargo build -p relay-plugin-ai
RELAY_PLUGIN_DIR="$PWD/plugins" cargo run -p relayd
```

The included `plugin.json` uses `../../target/debug/relay-plugin-ai`. Point `command` at the built binary if using a different target directory. Use the [normal plugin installation process](../../crates/relayd/README.md#install-a-plugin-package) for a packaged deployment.

Create an enabled **AI** instance with `tool` set to `opencode`, `claude-code`, or `codex`, and `path` set to the absolute path of the **native executable**, not an adapter or a shell command. Optional `timeoutSeconds` applies to each invocation; see the [host's timeout contract](../../crates/relayd/src/docs/execution-state.md).

```json
{"name":"OpenCode","pluginId":"ai","enabled":true,"config":{"tool":"opencode","path":"/opt/homebrew/bin/opencode"}}
```

## Actions

Each harness has one native submission path for both actions. Both accept `prompt` (nonblank, up to 64 KiB), optional `model` (native model ID), and `workspaceDir` (an absolute path to an existing directory, never shell-expanded). Omit `model` to use the harness default. OpenCode and Codex provide native model discovery without starting their shared services. A model ID can also be entered manually in the workflow form's **Template** field.

- **`ai.prompt`** submits a restricted turn and waits for its final text. Use `output.text` downstream. `output.tool` identifies the harness; `model`, `provider`, and `stopReason` are `null` where the harness doesn't report them. OpenCode and Codex use an empty temporary directory when `workspaceDir` is omitted. Claude Code requires a workspace already trusted in Claude Code.
- **`ai.code`** requires `workspaceDir`. It waits only for a native dispatch receipt, not for the task to finish. Output includes `tool`, `workspaceDir`, `sessionId`, and `status: "dispatched"`; OpenCode also returns `messageId`, Codex returns `turnId`. The harness owns the session after dispatch and can continue when Relay exits. Native permissions apply. A lost or invalid receipt after submission leaves the outcome unknown; inspect the native session before retrying.

### Native requirements

| Harness | `ai.prompt` | `ai.code` |
| --- | --- | --- |
| OpenCode | ⚠️ Uses the session HTTP API on a private loopback server (`serve --stdio`) with an in-memory database and restricted config env vars, then waits for the native turn. | Uses the same session HTTP API on the shared service (`service.json`). Start OpenCode normally so Relay can discover it and dispatch an interactive session. |
| Claude Code | ⚠️ Uses `--bg` with restricted settings and reads the session transcript for the completed reply. Requires a trusted workspace; sessions are saved in Claude's conversation history. | Uses the same `--bg` submission, with native project permissions. Requires a Claude Code release with background agents and a trusted workspace. Inspect the receipt with `claude agents`. |
| Codex | ⚠️ A private App Server launched over stdio, requesting `isolatedDynamicTools`, read-only sandbox, and no approvals. | Uses the same thread and turn RPCs on a separate App Server started with `codex app-server --listen unix://`. Use `codex --remote unix://` for native access and approvals. |

🔒 Use only trusted executables and workspace paths. The `ai.prompt` restrictions are harness settings, not a Relay OS sandbox; administrator-managed settings can still apply. Code sessions can modify files under native permissions. Prompts go to the selected provider and are retained in Relay run records. Claude Code's background launcher also receives the prompt as a process argument. Keep secrets out of prompts.

### Troubleshooting

Open the Run's logs, or read `logs` from `GET /api/runs/{id}`. AI actions record the tool, timeout budget, elapsed time and outcome. OpenCode also records process readiness, the session ID and prompt receipt, and (for `ai.prompt`) the wait and message-history stages. These diagnostics omit prompt and reply text, credentials, and raw native errors.

`status=queued` confirms OpenCode accepted the prompt, not that the provider received it. A `session wait` timeout does not tell you whether the provider streamed partial output. Use the session ID and time window to correlate with the [OpenCode service log](https://opencode.ai/docs/troubleshooting#check-the-background-service) and the provider or gateway logs. Relay does not automatically retry an `unknown` outcome.

## Proxy

Set a [Relay proxy](../../crates/relayd/README.md#proxy-settings), enable **Use Relay proxy** for **AI**, then restart `relayd`. Native subprocesses started by the plugin inherit Relay's standard proxy environment. This does not configure already-running shared services or Claude's background supervisor. Set their proxy in the native harness:

- **OpenCode:** configure [service environment variables](https://opencode.ai/docs/cli) (`opencode service set env HTTPS_PROXY <url>`, and likewise `HTTP_PROXY` and `NO_PROXY`), then restart the service.
- **Codex:** set the proxy environment when starting `codex app-server --listen unix://`.
- **Claude Code:** set the [network environment for background agents](https://code.claude.com/docs/en/network-config#apply-network-settings-to-background-agents) in its native settings.

## Replacing the former ACP plugin

The plugin and action IDs changed; they are not aliases. **If you have existing ACP instances, keep the old plugin installed during migration.** Removing it first can make the Instances page unavailable, even if those instances are disabled. If that happens, reinstall the previous plugin and restart `relayd` before migrating.

1. Install AI alongside ACP and create AI instances pointing to the native executables (`opencode`, `claude`, or `codex`). Re-enable the proxy for `ai` if needed.
2. Update each workflow to use the new instance and `ai.prompt` or `ai.code`. Keep matching parameters and check model IDs against the native catalog.
3. Resolve old runs that may still need resume or rerun; run snapshots and history are not rewritten. Delete the old instances, then remove the old plugin and restart `relayd`.

```sh
cargo test -p relay-plugin-ai
```
