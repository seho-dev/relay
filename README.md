# Relay

Relay is an early-stage, plugin-driven automation workbench. It supports event-triggered linear workflows, manual approvals, and live run logs. It does not yet ship a user interface or third-party plugins.

- `crates/relayd`: Rust microkernel for workflow execution, SQLite storage, and the HTTP and WebSocket APIs.
- `crates/relay-sdk`: the contract between the host and its plugins.
- `plugins/relay-plugin-demo`: a sample plugin that exercises triggers, actions, and quick actions.

## Run locally

```bash
cargo run -p relayd
```

By default, Relay listens on `127.0.0.1:3000`. Use `GET /api/plugins` to list registered plugins. Keep the local database and encryption key in `relay-data/` out of version control.

## Tests

```bash
cargo check --workspace && cargo test --workspace
```
