# relayd

The Relay host kernel: it discovers plugins, runs workflows, persists state, and serves the local HTTP/WebSocket API. Platform logic lives in plugins, never here.

## Run locally

From the repository root:

```bash
cargo build --workspace
RELAY_PLUGIN_DIR="$PWD/plugins" cargo run -p relayd
```

| Variable | Default | Meaning |
| :--- | :--- | :--- |
| `RELAY_LISTEN` | `127.0.0.1:3000` | Listen address for HTTP and WebSocket. |
| `RELAY_DATA_DIR` | `relay-data` | Database, secret key, and manifest cache. |
| `RELAY_PLUGIN_DIR` | `plugins/` next to the `relayd` executable | The only plugin directory, for both uploads and manual placement. |

🔒 The API is unauthenticated and loopback-only. Do not expose it through a public proxy without authentication. Keep `RELAY_DATA_DIR` private.

Set `RELAY_PLUGIN_DIR` to a writable location if `plugins/` cannot be created next to the executable.

For workspace development, point `RELAY_PLUGIN_DIR` at the workspace's `plugins/` as above. Rebuild the plugin and restart `relayd`; no archive is needed. If you use a custom Cargo target directory, set `command` in each workspace `plugin.json` to the absolute path of its executable.

## Install a plugin package

Upload a `.tar.gz` containing one `plugin.json`, a built executable, and any files it needs. The descriptor may be at the archive root or in a subdirectory. `command` is relative to the descriptor and must resolve to an executable file inside the archive. You can preserve the workspace layout: a descriptor at `plugins/relay-plugin-demo/plugin.json` can use `../../target/debug/relay-plugin-demo` if the archive includes that executable at `target/debug/relay-plugin-demo`. No platform metadata is required; use an executable suitable for the machine running `relayd`.

To make a self-contained Demo package from the workspace root:

```bash
cargo build --release -p relay-plugin-demo --target-dir target
stage="$(mktemp -d)"
install -m 755 target/release/relay-plugin-demo "$stage/relay-plugin-demo"
printf '%s\n' '{"id":"demo","protocolVersion":1,"hostVersion":"^0.1","command":"relay-plugin-demo"}' > "$stage/plugin.json"
COPYFILE_DISABLE=1 tar -czf "$PWD/demo.tar.gz" -C "$stage" .
```

For an isolated upload test, use a fresh plugin directory so the workspace `demo` does not conflict:

```bash
test_root="$(mktemp -d)"
export RELAY_DATA_DIR="$test_root/data" RELAY_PLUGIN_DIR="$test_root/plugins"
cargo run -p relayd &
```

Once the server is listening:

```bash
curl --fail-with-body http://127.0.0.1:3000/api/plugin-installations/upload \
  -H 'Content-Type: application/gzip' \
  --data-binary @demo.tar.gz
```

A GUI sends the same raw file bytes, not its local path or a multipart form. Uploads are limited to 64 MiB compressed and 256 MiB uncompressed. Links, special files, and paths outside the package are rejected. Uploads preserve the archive tree under `<RELAY_PLUGIN_DIR>/<pluginId>/` without overwriting an existing plugin. To add a plugin manually, place its tree in any immediate subdirectory of `RELAY_PLUGIN_DIR`. Each such tree contains one `plugin.json`. Restart `relayd`, then check `/api/plugin-states` for `ready`.

Use `DELETE /api/plugin-installations/<pluginId>` to schedule removal of an uploaded or manually placed plugin. Any saved instance (even disabled) blocks removal with `409`. The restart deletes the plugin's entire subdirectory and cached manifest, but not workflows or runs. If the configured directory is the workspace `plugins/`, that includes the corresponding workspace source directory.

🔒 Install only trusted packages. On startup, the executable runs with the host user's privileges, not inside an OS sandbox.

## API

| Endpoint | Purpose |
| :--- | :--- |
| `GET /api/plugins` | Manifests of started or cached offline plugins, including their [form schemas](../relay-sdk/docs/wire-protocol.md#form-schemas). |
| `GET /api/plugin-states` | Live plugin status and discovery errors. |
| `GET /api/plugin-installations` | Plugins in `RELAY_PLUGIN_DIR`, with `pluginId`, `pendingRemoval`, and `restartRequired`. |
| `POST /api/plugin-installations/upload` | Install a local `.tar.gz`; returns `201` and the installation record. |
| `DELETE /api/plugin-installations/:id` | Schedule package removal; returns the record with `pendingRemoval` and `restartRequired` set. |
| `GET /api/instance-states` | Live instance status and listener health, if reported. |
| `POST /api/instances` | Create an instance for a plugin. |
| `POST /api/instances/:id/options` | Resolve dynamic selector options for the enabled instance. |
| `POST /api/workflows` | Define a workflow. |
| `POST /api/workflows/:id/run` | Start a run of that workflow. |
| `GET /api/runs` | Recorded runs. |
| `POST /api/runs/:id/resume` | Resume a paused run with `step` or `all`. |

Connect to `/ws` for live events.

An instance accepts the optional top-level `timeoutSeconds`, an integer from 1 to 300, that bounds its `options` and `execute` calls. Omitted or null means the 120 second default.

See the [host source guide](src/AGENTS.md) for internals, or the [SDK quickstart](../relay-sdk/README.md) to build a plugin.
