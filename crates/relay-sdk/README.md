# relay-sdk

Build a Relay plugin in Rust without depending on the host. Start with the [Demo plugin](../../plugins/relay-plugin-demo/README.md).

## Build a plugin

1. Create a binary crate. In this workspace, add it to the root `Cargo.toml` and use `relay-sdk.workspace = true` under `[dependencies]`. Outside the workspace, use a path dependency pointing to `crates/relay-sdk` in a Relay checkout.
2. Implement `PluginHandler` (see the contract below).
3. Call `relay_sdk::serve(Arc::new(your_plugin)).await` from your async entry point. See the [Demo entry point](../../plugins/relay-plugin-demo/src/main.rs). Use `TriggerEmitter::emit` to send trigger events and keep stdout reserved for the protocol.

### Handler contract

| Method | Duty |
| :--- | :--- |
| `describe() -> PluginManifest` | The [manifest](../../.opencode/skills/plugin-protocol/references/wire-protocol.md#manifest) returned by `handshake`: triggers and [form schemas](../../.opencode/skills/plugin-protocol/references/wire-protocol.md#form-schemas) for instances, actions, and quick actions. |
| `start_instance(instance_id, config, emitter)` | Bring one instance up. Keep its state here; the host never inspects it. |
| `stop_instance(instance_id)` | Tear that instance down. |
| `resolve_options(instance_id, source, form_state)` | Optional. Supply dynamic form choices. |
| `execute(ctx)` | Run an action and return its output and any artifacts. |

`execute` receives the execution id, the instance id and configuration, the action id, the action parameters, the incoming artifacts, and a `log_tx` for log lines. Return `relay_sdk::UncertainExecution` when the outcome is genuinely unknown, for example a write that may or may not have landed. The host records that call as `unknown` and never retries it; an ordinary error is a definitive failure.

## Load it locally

Put `plugin.json` in a plugin subdirectory of `RELAY_PLUGIN_DIR`, which defaults to `plugins/` next to `relayd`. For example, if the built executable sits beside the descriptor:

```json
{
  "id": "my-plugin",
  "protocolVersion": 1,
  "hostVersion": "^0.1",
  "command": "./my-plugin"
}
```

Fields: `id` (unique plugin ID), `protocolVersion` (currently `1`), `hostVersion` (supported `relayd` version range), `command` (executable path, relative to the descriptor or absolute), and the optional `args` array of command-line arguments.

Match `id`, `protocolVersion`, and `hostVersion` exactly in `PluginManifest`. Build your plugin, make sure `command` points to the executable, and [start or restart the host](../relayd/README.md). Check `GET /api/plugin-states` for `ready` and `GET /api/plugins` for the manifest.

See the [wire protocol](../../.opencode/skills/plugin-protocol/references/wire-protocol.md), [runtime notes](../../.opencode/skills/plugin-protocol/references/wire-runtime.md), and [plugin authoring guidelines](../../.opencode/skills/plugins/SKILL.md) for details.

## Verify

```bash
cargo test -p relay-sdk --lib
```
