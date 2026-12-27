# Plugin Process Lifecycle

How `relayd` discovers, validates, launches, supervises, and disposes of plugin child processes. The wire contract itself lives in [wire-protocol.md](wire-protocol.md).

## Discovery

- Discovery runs once inside `Kernel::open`, before the HTTP server starts.
- One daemon owns `<RELAY_DATA_DIR>` at a time via the exclusive `relayd.lock` file.
- `RELAY_PLUGIN_DIR` is the only plugin root. Each immediate subdirectory is a plugin tree with one `plugin.json`, which may be nested. Upload, manual placement, and workspace development use that same layout.
- Plugin subdirectories are scanned in sorted order without following symlinks. A duplicate `id` keeps the first directory (ignoring ASCII case); API uploads do not overwrite an existing ID.
- A descriptor that fails validation or a process that fails to launch becomes a typed failure state. The kernel still starts.
- Successful manifests are cached in `<RELAY_DATA_DIR>/manifests/<id>.json`. The cache is read before discovery, so a plugin whose executable is missing still exposes a manifest that lets existing instances be validated and redacted offline. A cached manifest does not authorize execution.
- A plugin without a successful or cached manifest is not listed by `/api/plugins` and cannot configure instances. Its failure stays visible in `/api/plugin-states`.

## Package installation and removal

Install and remove packages through the [HTTP API](../../../../crates/relayd/README.md#install-a-plugin-package). Upload validates the archive and descriptor and atomically publishes the files without running the executable. Package records describe disk state, not runtime readiness. The next startup launches and handshakes the executable normally.

### Archive constraints

Enforced by `crates/relayd/src/install_archive.rs`:

| Constraint | Rule |
| :--- | :--- |
| Platform | Unix only |
| Compressed upload size | Max 64 MiB (`MAX_UPLOAD_BYTES`) |
| Uncompressed tar size | Max 256 MiB (`MAX_TAR_BYTES`) |
| PAX/GNU metadata size | Max 4 MiB (`MAX_TAR_METADATA_BYTES`) |
| Allowed entry types | Regular files, directories, and PAX global extensions only |
| Rejected entries | Symlinks, hardlinks, FIFOs, sparse files, NUL bytes, paths escaping the package root, nonzero data after tar EOF |
| Descriptor | Exactly one `plugin.json` anywhere in the archive |
| Executable | `command` must be a relative path resolving inside the package to a regular file with owner execute bit (`0o100`) |

Extracted file permissions are normalized to `0o600 | (mode & 0o100)`.

### Removal

Removal is available for any plugin in `RELAY_PLUGIN_DIR` with no saved instances. It marks that subdirectory for removal and blocks new instances for the ID. The next startup deletes the subdirectory and cached manifest before launching plugins. Definitions and run history are not deleted.

## Validation order

1. Before spawning the child, the host validates the id charset and length, `protocolVersion == 1`, the `hostVersion` semver range against the running `relayd` version, and a non-empty command.
2. A relative command resolves against the descriptor directory; the child working directory is that same directory.
3. The child environment is cleared and repopulated from the allowlist defined in the [descriptor contract](wire-protocol.md#descriptor-format). Host API tokens are not forwarded. If the plugin ID is opted in via `proxy.plugins` in `<RELAY_DATA_DIR>/settings.json` (`GET /api/settings`, `PATCH /api/settings`; `false` opts out) and `proxy.url` is non-null, the child also receives `HTTP_PROXY`, `HTTPS_PROXY`, `http_proxy`, `https_proxy`, and `NO_PROXY`/`no_proxy` (`localhost,127.0.0.1,::1`); no OS proxy settings are imported. Saved settings are read at startup, so restart `relayd` after changing them. Stored `proxy.plugins` opt-ins can be cleared with `PATCH /api/settings` even after the plugin is uninstalled.
4. The handshake result must match the descriptor `id`, `protocolVersion`, and `hostVersion` string exactly. A mismatch shuts the client down and fails the launch.

## Launch and supervision

- The child is spawned with piped stdin and stdout, inherited stderr, `kill_on_drop`, and its own process group on macOS and Linux. Other platforms are refused.
- stdout carries protocol frames only; plugin diagnostics arrive on stderr.
- One reader task dispatches frames: the `trigger`, `listener_health`, and `log` notifications, or the response for a pending request id.
- One writer task serializes frames to stdin. Requests carry a `u64` id, so responses may arrive out of order.
- Every call defaults to 120 seconds. The `options` and `execute` calls of an instance use the `timeoutSeconds` of that instance when it is set, an integer from 1 to 300; `handshake`, `start`, and `stop` always keep the default.

## Failure and invalidation

| Situation | Result |
| :--- | :--- |
| `start` or `stop` times out | The plugin is invalidated, the process group is killed, the child is reaped |
| `stop` returns a definitive error | The plugin is invalidated and killed |
| EOF, child exit, write error, malformed frame | The process group is killed and every pending call fails as a transport error |
| `execute` times out or the transport fails | The call is recorded as `unknown`; the host does not replay it automatically |

Invalidation is one-way. The host never restarts a plugin process, so the instances of that plugin stay unavailable until the host itself restarts.

## Runtime state versus enabled intent

- `plugin_instances.enabled` is persisted intent. Plugin status and instance status are in-memory runtime state.
- A failed start, a crash, or a stop error never rewrites `enabled`. The intent survives in SQLite and stays visible in the configuration endpoints.
- Nothing retries a failed instance automatically. `Kernel::open` starts the instances whose intent is enabled, and the user can re-save or toggle an instance to retry.
- `InstanceStatus` is derived for the API: a disabled instance reports `stopped` unless it already failed, an instance whose plugin is not ready reports `stopped` or `failed`, and an instance whose plugin is missing reports `failed`.
- Listener health is runtime state as well. It is cleared on stop, replacement, or plugin exit and never reaches the database.

Status values and endpoint records are listed in [execution-state.md](../../../../crates/relayd/src/docs/execution-state.md#runtime-state-endpoints).

## Shutdown

`Kernel::shutdown` runs in a fixed order:

1. `operations.close()` stops new admissions.
2. Every plugin client is asked to shut down.
3. Each client waits until its child is gone.
4. `operations.drain()` waits for the operations already admitted to finish.

An ungraceful host kill cannot run this path. Use an external supervisor when orphan prevention matters.

## Security scope

- `RELAY_LISTEN` must resolve to a loopback address; remote binding is refused at startup. HTTP and WebSocket have no built-in authentication, including package upload and removal.
- Plugins run as the host user with no OS sandbox, so a descriptor must point at a trusted executable.
- Process groups contain descendants that stay in the group; deliberately detached descendants are not contained.
