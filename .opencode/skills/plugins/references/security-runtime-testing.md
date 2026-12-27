# Security, Runtime Safety, and Testing

Hardening, zero-hardcoding, error classification, trigger reliability, and test requirements for Relay plugins. For the exact child environment allowlist, proxy injection, frame bounds, and invalidation rules, read [wire-protocol.md](../../plugin-protocol/references/wire-protocol.md) and [process-lifecycle.md](../../plugin-protocol/references/process-lifecycle.md).

## Zero-Hardcoding Rules

Because `relayd` launches plugins with `env_clear()` plus a strict allowlist ([process-lifecycle.md#validation-order](../../plugin-protocol/references/process-lifecycle.md#validation-order)), relying on ambient environment data fails in production and breaks portability.

| Category | Bad (Forbidden) | Good (Required) |
| :--- | :--- | :--- |
| Custom env vars / `.env` | `std::env::var("MY_TOKEN")`, `option_env!("API_URL")`, loading `.env` | Declare fields in `configSchema` or `actions[].schema` (non-secret) and read from `config`, `params`, or `formState` |
| Endpoints, tenants, IDs | Hardcoded internal domain/IP/port, fixed `projectId`/`channelId`, fallback test credentials | Configure full `baseUrl` (including any installation subpath like `/gitlab`); use `default` only for optional public-cloud form prefill |
| Local machine paths | `/opt/homebrew/bin/...`, `/usr/local/bin/...`, `/Users/...`, `/tmp/...`, `~/...` | Accept executable/workspace paths via config or params (validated absolute, no shell expansion); use `tempfile::tempdir()` for temp dirs |
| TLS & proxy settings | Hardcoded proxy URL, bundled private CA, `danger_accept_invalid_certs(true)` | Use `rustls-tls-native-roots` (honors system roots, `SSL_CERT_FILE`, `SSL_CERT_DIR`); leave default env proxy enabled (use `.no_proxy()` only for private loopback subprocesses) |
| Dynamic catalogs | Static `enum` containing remote projects, channels, or models | Use `x-widget: select` + `x-options-source` + `resolve_options` |
| Host-owned timeout | Redeclaring `timeoutSeconds` in `configSchema` or ignoring host timeout | Implement `start_instance_with_timeout`, using `timeout_seconds.unwrap_or(DEFAULT_RPC_TIMEOUT_SECONDS)` with headroom |
| Descriptor & tests | Absolute path in `plugin.json`; fixed port `127.0.0.1:8080` or live internet in tests | Relative `command` in `plugin.json`; bind `127.0.0.1:0` ephemeral ports in tests |

## Input, Transport, and Subprocess Hardening

- **Boundary parsing**: Use `#[serde(rename_all = "camelCase", deny_unknown_fields)]` on config and parameter structs. Validate types, ranges, non-empty strings, and allowed values at the plugin boundary; do not assume the host checked every domain invariant.
- **URL safety**: Require `https` for remote `baseUrl` values (`http` only for `localhost`, `127.0.0.1`, or `::1`). Reject embedded credentials, query strings, and fragments. Append API paths via `Url::path_segments_mut()`, preserving any configured installation subpath.
- **Injection and traversal defense**: Reject `.`, `..`, `/`, NUL bytes, and control characters in IDs and path segments. Reject CLI option values starting with `-` and place `--` before untrusted CLI arguments.
- **HTTP client hygiene**: Mark auth headers with `HeaderValue::set_sensitive(true)`. Set `redirect::Policy::none()` and `retry::never()`. Configure explicit `connect_timeout`, per-request `timeout`, and an overall action `deadline` leaving headroom (for example 250 ms) inside the host RPC budget.
- **Size limits**: Stream response bodies with a hard byte cap (never buffer unbounded responses). Check serialized `ExecuteOutput` size well below the 1 MiB frame limit (for example 128–512 KiB) and fail instead of silently truncating.
- **Subprocess safety**: Spawn child commands with `Stdio::piped()` or `Stdio::null()` (never inherit `stdout`), `kill_on_drop(true)`, a `Semaphore` concurrency bound, and bounded reads (`take(MAX_BYTES + 1)`).
- **Logging and secret hygiene**: Use `eprintln!` for process diagnostics and `ctx.log_tx.try_send(...)` for execution logs so backpressure never blocks execution. Never print or return secrets, credentials, raw prompts/messages, or untrusted remote error bodies. Put secrets only on top-level `configSchema.properties` with `"x-widget": "secret"`, never in Action or QuickAction parameters.

## `UncertainExecution` Decision Matrix

`relay_sdk::UncertainExecution` maps to RPC `-32002`, telling the host to record `unknown` and never auto-retry. Ordinary `anyhow::Error` maps to `-32000` (`failed`).

| Situation | Return Type | Host Status |
| :--- | :--- | :--- |
| Invalid config/params, missing instance, unknown action | `anyhow::Error` | `failed` |
| Any read-only failure (GET timeout, 5xx, bad JSON, oversized response) | `anyhow::Error` | `failed` |
| Write rejected before side effect (4xx client error, excluding 408) | `anyhow::Error` | `failed` |
| Write or dispatch after send: transport error, timeout, 5xx, truncated/invalid JSON, output over size cap | `relay_sdk::UncertainExecution` | `unknown` |

When unsure whether a mutating call landed, return `UncertainExecution` with a safe diagnostic telling the operator what to inspect before retrying.

## Trigger and `ListenerHealth` Patterns

- **No history replay**: Polling establishes a baseline on its first scan without emitting historical items; WebSocket listeners deliver live events only. Filter self-authored events where the domain requires it.
- **Bounded work and backoff**: Cap pagination and dedup window size; on overflow, drop overlap and report `ListenerHealth::Degraded`. Parse HTTP 429 `Retry-After` (clamped) and apply capped exponential backoff on transient errors. Use ping heartbeats and dead-connection timeouts on WebSocket streams.
- **Health transitions**: Report `Starting` -> `Healthy` / `Degraded` / `Failed` via `emitter.report_health` only when the state changes. Latch unrecoverable auth failures (such as rejected password renewal) to `Failed` to prevent account lockout loops. Keep listener health independent of Actions, and exit the background loop immediately when `emitter` returns an error.

## Required Test Matrix

Run all tests offline against scripted local servers bound to `127.0.0.1:0`.

### Unit & Local Server Tests (`src/tests.rs`)

| Area | Must Assert |
| :--- | :--- |
| Manifest & descriptor parity | `plugin.json` matches `describe()` (`id`, `protocolVersion`, `hostVersion`); secrets marked at top-level `properties`; `<id>.` prefixes align with dispatch match arms |
| Schema completeness & parity | Every Action/QuickAction/Trigger has non-empty `title`, English `description`, `additionalProperties: false` (inputs), `outputSchema`, and array `items`; real `execute` outputs and `TriggerEvent.payload` contain every declared key with matching JSON types |
| Config & input boundaries | Rejects non-HTTPS non-loopback URLs, userinfo/query/fragment, mixed `oneOf` auth, unknown fields, oversized inputs, traversal (`..`, `/`), NUL/control chars, leading `-` |
| Transport & security | Refuses redirects, enforces response/output size caps, omits secrets and remote bodies from errors, respects `Retry-After` |
| Error classification | Ambiguous writes return `UncertainExecution`; reads and definitive 4xx rejections return ordinary errors |
| Triggers & health | Baseline emits nothing, self-events filtered, dedup/overlap works, truncation degrades health, transitions report on change only |
| Instance lifecycle | Failed start does not register or leak tasks; duplicate start fails; stop aborts background task and rejects later Actions |

### Real-Binary Stdio Protocol Test (`tests/protocol.rs`)

Spawn `env!("CARGO_BIN_EXE_relay-plugin-<id>")` using `Command::env_clear()` plus allowlist-only env vars (`PATH`, `HOME`, optional proxy vars). Drive `handshake`, `start`, `options`, `execute`, and `stop` with `relay_sdk::{read_message, write_message}` to prove zero hidden env dependency and pure `stdout` framing. See `plugins/relay-plugin-ai/tests/native_ai.rs` for the repository pattern.
