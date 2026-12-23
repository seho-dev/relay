# Wire Protocol v1

Scope: the published contract between `relayd` and a plugin child process. The SDK-side runtime internals live in [wire-runtime.md](wire-runtime.md); the developer quickstart lives in the [SDK README](../README.md).

## Framing

- UTF-8 JSON-RPC 2.0 objects, one newline-terminated JSON object per frame.
- A complete frame, including its newline, is at most 1 MiB.
- A truncated, malformed, oversized, or invalid-version frame received from the peer closes the connection. There is no resynchronization.
- A frame built locally that exceeds the limit is rejected before it reaches a queue.
- Stdout carries protocol frames only. Diagnostics go to stderr.
- Request IDs are numeric `u64`, so responses may arrive out of order.

## Envelope

| Field | Rule |
| :--- | :--- |
| `jsonrpc` | Always `"2.0"` |
| `id` | Present on requests and responses, absent on notifications |
| `method` | Requests and notifications only |
| `params` | Requests and notifications only |
| `result` / `error` | Responses only, exactly one of the two |

An error object carries an integer `code` and a string `message`.

## Manifest

The `handshake` result is the plugin manifest:

| Field | Meaning |
| :--- | :--- |
| `id` | Plugin id. It must equal the descriptor `id`. |
| `protocolVersion` | Always `1` for this protocol version. |
| `hostVersion` | `semver` range of hosts the plugin supports. It must equal the descriptor `hostVersion` string. |
| `name` | Display name. |
| `configSchema` | JSON Schema of the instance configuration. A field marked `x-widget: secret` is encrypted by the host at rest. |
| `triggers` | `{id, name}` list. |
| `actions` | `{id, name, schema}` list; the schema validates the Action parameters. |
| `quickActions` | `{id, name, schema, requires}` list; `requires` names the artifact types the Action needs. |

## Host methods

| Method | Parameters | Result |
| :--- | :--- | :--- |
| `handshake` | `{protocolVersion, hostVersion}` | `PluginManifest` |
| `start` | `{instanceId, config}` | `{}` |
| `stop` | `{instanceId}` | `{}` |
| `options` | `{instanceId, source, formState}` | `SelectOption[]` |
| `execute` | `{executionId, instanceId, instanceConfig, actionId, params, artifacts}` | `{output, artifacts}` |

- `handshake` is required before any other method. The compatibility fields of the returned manifest must match the descriptor exactly.
- `execute` carries the `executionId` that the host persists on the step or quick-action record. Use it to route log lines.
- `options` backs the `x-options-source` selectors of the configuration form.
- `start` and `stop` are per instance; one child process serves every instance of one plugin.

## Plugin notifications

Notifications omit `id`.

| Method | Parameters |
| :--- | :--- |
| `trigger` | `{instanceId, triggerId, payload}` |
| `log` | `{executionId, message}` |
| `listener_health` | `{instanceId, listenerHealth}` |

- Trigger and listener-health notifications must name an instance of this plugin. A notification for a previously owned but stopped instance is ignored; a genuinely foreign instance ID stays a protocol violation.
- `listenerHealth` is `starting`, `healthy`, `degraded`, or `failed`. Build the host and reporting plugins together when using listener health.
- Plugin, instance, and listener-health events omit `runId`. Only real run events carry it.

## Error codes

| Code | Meaning |
| :--- | :--- |
| `-32000` | Handler failure |
| `-32001` | Incompatible host handshake |
| `-32002` | Action outcome uncertain |
| `-32601` | Unknown method |
| `-32602` | Malformed method parameters |

`-32002` is the only code that changes the recorded outcome: the host stores the action as `unknown` and never retries it. Every other code is a definitive `failed`.

## Descriptor format

Each plugin lives in its own immediate subdirectory of `RELAY_PLUGIN_DIR` and contains one `plugin.json`. The descriptor can be at the top of that subdirectory or nested inside it:

```json
{"id":"example","protocolVersion":1,"hostVersion":"^0.1","command":"./plugin","args":[]}
```

| Field | Rule |
| :--- | :--- |
| `id` | Required. 1–128 ASCII letters, digits, `-`, `_`, `.`, excluding `.` and `..`. |
| `protocolVersion` | Required. Must equal `1`. |
| `hostVersion` | Required. A `semver::VersionReq` checked against the running `relayd` version before the process is spawned. |
| `command` | Required, non-empty. A relative path resolves against the descriptor directory, not `PATH`. No shell expansion is performed. |
| `args` | Optional. Extra arguments passed to the command. |

- The child working directory is the descriptor directory.
- The child environment is cleared and repopulated from an allowlist: `PATH`, `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TZ`, `SSL_CERT_FILE`, `SSL_CERT_DIR`. Host API tokens and arbitrary variables are not forwarded; plugin credentials belong in the instance configuration.
- The handshake manifest must match the descriptor `id`, `protocolVersion`, and `hostVersion` string exactly.
- Plugins run with the host user's privileges and are not sandboxed. Only point a descriptor at a trusted executable.

## Bounds

- A host call times out after 5 seconds. An `execute` timeout does not cancel work already running in the child.
- The host bounds the outgoing, pending, and trigger queues at 128 and the execution log queues at 64. The SDK bounds its writer and trigger queues and its concurrent handlers at 128.
- A queue overflow fails the affected call or terminates the offending process instead of allocating without bound.
- A start or stop timeout, an unconfirmed stop, EOF, child exit, write failure, or protocol failure fails every pending call. Actions are never replayed.
- The host never restarts a plugin process, and there is no URL installation, build, or update service. A future installer only has to create the descriptor directory format.

Host-side discovery, launch, invalidation, and shutdown rules live in [process-lifecycle.md](../../relayd/src/docs/process-lifecycle.md).
