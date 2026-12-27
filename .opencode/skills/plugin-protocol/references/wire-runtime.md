# SDK Wire Runtime

Plugin-side runtime inside `relay-sdk`. The published wire contract and descriptor constraints live in [wire-protocol.md](wire-protocol.md); the developer quickstart lives in the [SDK README](../../../../crates/relay-sdk/README.md).

## Module layout

[`crates/relay-sdk/src/lib.rs`](../../../../crates/relay-sdk/src/lib.rs) holds the whole crate. Read it in this order:

| Region | Contents |
| :--- | :--- |
| Constants | `PROTOCOL_VERSION`, `MAX_FRAME_BYTES` (1 MiB), `QUEUE_CAPACITY` (128), `DEFAULT_RPC_TIMEOUT_SECONDS` (120), `MAX_INSTANCE_TIMEOUT_SECONDS` (300) |
| Wire types | `Message`, `RpcError`, `ExecuteRequest`, `ExecuteOutput`, `ContextArtifact` |
| Codec | `read_message`, `write_message`, `encode_message` |
| Runtime | `serve` |
| Contract | `PluginHandler`, `PluginManifest`, `TriggerEmitter`, `ExecuteContext` |

## Frame rules

Implementation rules behind the [framing contract](wire-protocol.md#framing):

- `read_message` accumulates chunks until the newline is found, rejects an oversized frame, and treats a truncated frame at EOF as an error.
- Every decoded envelope is validated: `jsonrpc` must be `2.0`; a request carries `method` and `params` and no `result`/`error`; a response carries `id` and exactly one of `result`/`error`.
- `encode_message` serializes and appends the newline, so a local oversize is rejected before the frame reaches a queue.

## serve loop

- Requests are read from stdin and each one is dispatched to its own task; the reader never waits for a handler.
- Handler concurrency is bounded by a semaphore with `QUEUE_CAPACITY` permits. Exhausting permits ends `serve` with `request limit exceeded`.
- `handshake` compares the request `protocolVersion` and the `hostVersion` range against the manifest and answers `-32001` when they are incompatible.
- Every other method requires a successful handshake first.
- Outgoing frames pass through one writer task, so a handler can never interleave bytes with another handler.
- Trigger events become `trigger` notifications; execute log lines become `log` notifications keyed by the execution id.
- After an `execute` handler returns, the runtime closes the log channel and forwards buffered logs that fit the frame limit before the execute response. A background task holding a clone of `log_tx` does not keep the channel open.

## Error codes

Published codes are listed in [wire-protocol.md](wire-protocol.md#error-codes). This runtime raises them here:

| Code | Raised by |
| :--- | :--- |
| `-32001` | Handshake with an incompatible host |
| `-32002` | `UncertainExecution` returned from `execute` |
| `-32601` | Unknown method |
| `-32602` | Parameter deserialization |
| `-32000` | Any other handler error |

`response_frame` replaces an oversized result with an error frame, so a response always fits the frame limit. For `execute`, an oversized response maps to `-32002` (uncertain outcome).

## Instance scoping

- The handler manages its own instance state and must stop its workers in `stop_instance`.
- `report_health` rejects a different instance id and drops reports from a generation deactivated by stop, replacement, or a failed start.
- `emit` sends a trigger using the instance id supplied by the handler. The host ignores notifications for known stopped instances and rejects foreign instance IDs.

`ExecuteContext` carries the execution and instance IDs, instance configuration, action ID, parameters, artifacts, and `log_tx`. Send log lines on `log_tx` before the handler returns. Return `ExecuteOutput` with `output` and an `artifacts` list, which may be empty. A `ContextArtifact` serializes its kind as `type`. Return `UncertainExecution` for an action whose outcome cannot be confirmed, not for a definitive error.

## Change boundaries

Every change below **must** also update [wire-protocol.md](wire-protocol.md) and this file in the same change:

| Task | Where |
| :--- | :--- |
| New protocol method | `serve` match arm plus a wire type |
| New error code | `serve` error mapping plus the code list in [wire-protocol.md](wire-protocol.md) |
| New manifest field | `PluginManifest` and its serde attributes |
| New bound | Constant block in `crates/relay-sdk/src/lib.rs`, plus the matching host bound in [`crates/relayd/src/process.rs`](../../../../crates/relayd/src/process.rs) |
| New notification | Forwarding task in `serve` plus `TriggerEmitter` |

The host side of the protocol lives in [`crates/relayd/src/process.rs`](../../../../crates/relayd/src/process.rs). It reuses this crate's message types and its framing codec, so both sides must agree on codes, field names, and bounds.
