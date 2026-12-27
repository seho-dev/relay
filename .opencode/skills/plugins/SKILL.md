---
name: plugins
description: Relay plugin authoring guidelines and guardrails. Load before creating, modifying, refactoring, or reviewing any Relay plugin under plugins/. Enforces zero hardcoded environment data or variables, unified directory layout, full extensibility, complete and accurate Action/Trigger schemas for workflow composition, runtime safety, and verification. Depends on the plugin-protocol skill.
---

# Relay Plugin Authoring Guidelines

Rules for designing, implementing, refactoring, and reviewing standalone Relay plugins under `plugins/`.

**Prerequisite**: Read [`plugin-protocol`](../plugin-protocol/SKILL.md) first for the authoritative wire contract, manifest and schema keyword subset, descriptor rules, child environment allowlist, and host process lifecycle. Do not duplicate protocol specs inside plugin docs or author guides; if a plugin requires a protocol change, update `plugin-protocol` in the same change.

## Core Invariants (MUST)

1. **Host isolation**: Depend only on `relay-sdk` and external libraries. Never depend on `relayd` internals, and never add per-plugin branches or custom frontend UI in the host or UI app.
2. **Single process, multi-instance**: One child process serves every instance of a plugin concurrently. Store credentials, clients, sessions, and background tasks per `instance_id` inside a thread-safe registry with `Drop` cleanup. Never hold instance state in process globals. Support config changes through host `stop` -> `start` only; do not implement in-process config reload or private local persistence files.
3. **Zero hardcoded environment data or variables**: Never read secrets, URLs, accounts, IDs, or config from custom environment variables or `.env` files (the host clears the child environment to the allowlist in [process-lifecycle.md](../plugin-protocol/references/process-lifecycle.md#validation-order)). Never hardcode internal domains/IPs/ports, tenant/project/channel IDs, local machine paths (`/opt/homebrew`, `/Users/...`, `/tmp`, `~/...`), proxy URLs, TLS verification bypasses, static `enum` values for dynamic remote catalogs, developer machine paths in `plugin.json`, or fixed ports in tests.
4. **Unified directory structure**: Place every plugin at `plugins/relay-plugin-<id>/` with the standard layout: minimal `src/main.rs`, `src/lib.rs`, dedicated `src/manifest.rs` (SSOT for IDs and schemas), domain/transport module (`src/api.rs` or `src/providers/`), optional `src/trigger.rs`, `src/tests.rs`, `tests/protocol.rs`, `plugin.json`, `README.md`, `AGENTS.md`, and `docs/integration.md`.
5. **Complete, accurate schemas for free workflow composition**: Every Action, QuickAction, and Trigger must declare complete `schema` and `outputSchema` metadata (`type`, `title`, English `description`, constraints, array `items`, downstream wiring hints) that matches actual runtime JSON under the host's strict MiniJinja evaluator. Design atomic, composable primitives rather than hardwired multi-step flows.
6. **Extensible by design**: Define all IDs once as `<plugin_id>.<snake_case>` constants in `manifest.rs`. Use typed `enum`/module boundaries for auth modes and providers, `resolve_options` for instance-dependent choices, `ContextArtifact` + `quickActions` where reusable domain objects apply, additive backward-compatible evolution, and `.tar.gz` packaging readiness.
7. **Protocol and runtime safety**: Reserve `stdout` strictly for `relay_sdk::serve` frames (no `println!`/`dbg!`; never let child processes inherit `stdout`). Classify uncertain writes/dispatches with `relay_sdk::UncertainExecution`. Enforce strict URL, ID, size, concurrency, and timeout bounds. Never leak secrets, raw prompts, or untrusted remote error bodies into logs or errors. Never hold registry locks across network/IO `.await`.

## Reference Map

| Concern | Document |
| :--- | :--- |
| Directory layout, Cargo/descriptor setup, module templates, docs structure | [references/layout-and-templates.md](references/layout-and-templates.md) |
| Complete Action/Trigger schemas, type parity, strict templates, composability, compatibility | [references/schema-and-composability.md](references/schema-and-composability.md) |
| Zero-hardcoding table, input/transport/subprocess hardening, `UncertainExecution`, triggers, test matrix | [references/security-runtime-testing.md](references/security-runtime-testing.md) |
| Wire protocol, framing, envelopes, error codes, schema keywords, env allowlist, host lifecycle | [plugin-protocol](../plugin-protocol/SKILL.md) |

## Authoring Workflow

1. **Design composable primitives and schemas**: Define atomic Triggers, Actions, QuickActions, Artifacts, and full `configSchema`/`schema`/`outputSchema` shapes before coding.
2. **Scaffold unified layout**: Create `plugins/relay-plugin-<id>/`, register the crate in root `Cargo.toml`, and author `plugin.json` with relative paths.
3. **Implement `manifest.rs` SSOT and validated `Config`**: Centralize ID constants and schemas; parse external configuration and params with `deny_unknown_fields` and explicit runtime checks.
4. **Implement transport, actions, and triggers**: Apply URL/ID/size/timeout bounds, `set_sensitive(true)`, `Policy::none()`, `retry::never()`, `UncertainExecution` on ambiguous writes, and bounded trigger/health loops.
5. **Write comprehensive offline tests**: Add unit + scripted local `TcpListener` (`127.0.0.1:0`) tests in `src/tests.rs` (including schema completeness and runtime payload parity) and an `env_clear()` real-binary stdio test in `tests/protocol.rs`.
6. **Sync docs and verify workspace**: Write `README.md`, `docs/integration.md`, and `AGENTS.md`, register the plugin under Maintained plugins in root `AGENTS.md`, then run `cargo test -p relay-plugin-<id>` and `cargo check --workspace && cargo test --workspace`.

## Delivery Checklist

- [ ] Crate depends only on `relay-sdk` and external libraries; no host or frontend plugin-specific branches added.
- [ ] Single child process isolates all state per `instance_id`, cleans up tasks on `stop` and `Drop`, and never holds locks across `.await`.
- [ ] Zero custom env vars, `.env` reads, hardcoded endpoints/IDs/paths/proxies, TLS bypasses, or fixed test ports.
- [ ] Directory matches `references/layout-and-templates.md`, with minimal `src/main.rs` and dedicated `src/manifest.rs` SSOT.
- [ ] `plugin.json` uses relative `command` and matches `describe()` (`id`, `protocolVersion`, `hostVersion`).
- [ ] Every Action, QuickAction, and Trigger has complete `schema`/`outputSchema` (`type`, `title`, English `description`, constraints, array `items`) verified against real runtime payloads.
- [ ] Dynamic choices use `resolve_options`; secrets live on top-level `configSchema.properties` only; `timeoutSeconds` is not redeclared.
- [ ] `stdout` is pure protocol frames; errors/logs omit secrets and remote error bodies; ambiguous writes return `UncertainExecution`.
- [ ] `src/tests.rs` and `tests/protocol.rs` pass offline under `env_clear()`.
- [ ] Plugin `README.md`, `docs/integration.md`, `AGENTS.md`, and root `AGENTS.md` are synced.
- [ ] `cargo test -p relay-plugin-<id>` and `cargo check --workspace && cargo test --workspace` pass.
