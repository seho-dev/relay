# Demo plugin

A reference plugin for trying Relay locally or starting your own plugin. One child process serves every instance.

## Run locally

From the repository root, build with `cargo build -p relay-plugin-demo`, then [start the host](../../crates/relayd/README.md). Use `demo` as the `pluginId` when creating an instance.

`plugin.json` sits next to the sources and points at the workspace target directory:

```json
{"id":"demo","protocolVersion":1,"hostVersion":"^0.1","command":"../../target/debug/relay-plugin-demo","args":[]}
```

With a custom Cargo target directory, change `command` to the absolute path of the built executable.

## Configuration

| Field | Required | Notes |
| :--- | :--- | :--- |
| `name` | yes | Instance name. |
| `token` | yes | Secret value; the host encrypts it at rest. |
| `prefix` | no | Prefix of the dynamic `choices` option label. |
| `choice` | no | Select bound to the `choices` option source. |
| `autoPing` | no | Emit one `demo.ping` after the instance starts. |
| `pingDelayMs` | no | Delay of that ping, default 100 ms. |

## Ids

| Kind | ID | Notes |
|---|---|---|
| Trigger | `demo.ping` | Payload is free-form. |
| Action | `demo.produce` | Returns a `demo.item` artifact. |
| Action | `demo.consume` | Echoes its parameters. |
| Quick action | `demo.quick_note` | Requires an incoming `demo.item` artifact. |

## Reference

- [SDK quickstart](../../crates/relay-sdk/README.md): build and load a plugin.
- [Wire protocol](../../.opencode/skills/plugin-protocol/references/wire-protocol.md): the published contract.
- [Plugin authoring guidelines](../../.opencode/skills/plugins/SKILL.md): layout, schema, safety, and testing rules.
- [Host API](../../crates/relayd/README.md): configuration, workflow, and run endpoints.

## Verification

```bash
cargo test -p relayd --test kernel
```

The `stdio-fixture` example in `examples/` is a test double for the kernel integration tests, which build it automatically and run it as a real child process.
