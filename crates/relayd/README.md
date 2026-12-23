# relayd

The Relay host kernel: it discovers plugins, runs workflows, persists state, and serves the local HTTP/WebSocket API. Platform logic lives in plugins, never here.

## Run locally

From the repository root:

```bash
cargo build --workspace
cargo run -p relayd
```

| Variable | Default | Meaning |
| :--- | :--- | :--- |
| `RELAY_LISTEN` | `127.0.0.1:3000` | Listen address for HTTP and WebSocket. |
| `RELAY_DATA_DIR` | `relay-data` | Database, secret key, and manifest cache. |
| `RELAY_PLUGIN_DIR` | `plugins` | Directory scanned once at startup for plugin descriptors. |

🔒 The API is unauthenticated and loopback-only. Keep `RELAY_DATA_DIR` private. If you use a custom Cargo target directory, set the `command` in each bundled `plugin.json` to the absolute path of its executable.

## API

| Endpoint | Purpose |
| :--- | :--- |
| `GET /api/plugins` | Manifests of the plugins that started, plus the cached manifest of a plugin that is offline. |
| `GET /api/plugin-states` | Live plugin status and discovery errors. |
| `GET /api/instance-states` | Live instance status and listener health, if reported. |
| `POST /api/instances` | Create an instance for a plugin. |
| `POST /api/workflows` | Define a workflow. |
| `POST /api/workflows/:id/run` | Start a run of that workflow. |
| `GET /api/runs` | Recorded runs. |
| `POST /api/runs/:id/resume` | Resume a paused run with `step` or `all`. |

Connect to `/ws` for live events.

See the [host source guide](src/AGENTS.md) for internals, or the [SDK quickstart](../relay-sdk/README.md) to build a plugin.
