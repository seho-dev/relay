---
name: plugin-protocol
description: Authoritative Relay plugin-to-host protocol contract (wire framing, JSON-RPC methods/notifications, error codes, manifest and schema subset, descriptor format, SDK runtime, and host process lifecycle). Load whenever modifying relay-sdk, relayd plugin supervision, schema/template/condition consumers, or authoring/reviewing plugins. MUST be updated automatically in the same change whenever the contract evolves.
---

# Relay Plugin-Host Protocol Contract

Single source of truth for the runtime contract between `relayd`, `relay-sdk`, UI schema/variable/condition consumers, and standalone Relay plugins.

## Living Contract & Auto-Sync Mandate

**MUST**: Whenever business requirements or code changes alter any part of the plugin-host contract, update the matching reference file(s) under `.opencode/skills/plugin-protocol/references/` in the **same change**—alongside code and focused tests—without waiting for a separate documentation request.

### Change-to-File Sync Matrix

| Codebase File(s) | Contract Area | Update Reference |
| :--- | :--- | :--- |
| `crates/relay-sdk/src/lib.rs` | Constants, wire types, `serve` loop, `PluginHandler`, error codes, manifest fields | [references/wire-protocol.md](references/wire-protocol.md), [references/wire-runtime.md](references/wire-runtime.md) |
| `crates/relayd/src/process.rs` | Descriptor validation, env allowlist, proxy env injection, timeouts, supervision, invalidation, shutdown | [references/wire-protocol.md](references/wire-protocol.md), [references/process-lifecycle.md](references/process-lifecycle.md) |
| `crates/relayd/src/install_archive.rs`, `crates/relayd/src/installations.rs`, `crates/relayd/src/plugins.rs` | `.tar.gz` archive bounds and validation, install and removal lifecycle | [references/process-lifecycle.md](references/process-lifecycle.md) |
| `crates/relayd/src/proxy.rs`, `crates/relayd/src/settings.rs`, `crates/relayd/src/instances.rs` | Settings-backed proxy opt-in, `timeoutSeconds`, secret encryption and redaction | [references/process-lifecycle.md](references/process-lifecycle.md), [references/wire-protocol.md](references/wire-protocol.md) |
| `src/api/schema.ts`, `src/api/variables.ts`, `src/api/conditions.ts`, `crates/relayd/src/template.rs` | Form schema keywords, `outputSchema` typing, variable binding, condition operators, strict MiniJinja resolution | [references/wire-protocol.md](references/wire-protocol.md) |

Pure host persistence, the fixed three-table SQLite schema, run recovery, manual gates, and rerun semantics remain in [execution-state.md](../../../crates/relayd/src/docs/execution-state.md).

## Contract Map

| Document | Scope |
| :--- | :--- |
| [references/wire-protocol.md](references/wire-protocol.md) | Framing, JSON-RPC 2.0 envelope, manifest, `outputSchema` & composition semantics, form schemas, host methods, notifications, error codes, descriptor format, bounds |
| [references/wire-runtime.md](references/wire-runtime.md) | `relay-sdk` `src/lib.rs` layout, frame validation, `serve` loop, error mapping, instance scoping, change boundaries |
| [references/process-lifecycle.md](references/process-lifecycle.md) | Discovery, `.tar.gz` package installation/removal, validation order, env/proxy rules, supervision, invalidation, runtime state vs `enabled` intent, shutdown, security scope |
| [plugins](../plugins/SKILL.md) | Authoring rules for standalone Relay plugins consuming this contract |
| [execution-state.md](../../../crates/relayd/src/docs/execution-state.md) | Host SQLite storage, run/step/quick-action status rules, recovery, approval gates, secret storage |

## Core Invariants Quick Reference

| Anchor | Pinned Value / Rule |
| :--- | :--- |
| `protocolVersion` | `1` (must match descriptor and handshake manifest) |
| `MAX_FRAME_BYTES` | `1024 * 1024` (1 MiB, including trailing `\n`) |
| `QUEUE_CAPACITY` | `128` (SDK writer/triggers/handlers; host outgoing/pending/triggers) |
| Host execution log queue | `64` (full queue drops log entry with at-most-once stderr warning) |
| Default RPC timeout | `120` s (`handshake`, `start`, `stop` always use `120` s) |
| Instance `timeoutSeconds` | Integer `1..=300` (bounds `options` and `execute` only) |
| Error codes | `-32000` (handler failure), `-32001` (incompatible handshake), `-32002` (uncertain outcome, never retried), `-32601` (unknown method), `-32602` (malformed params) |
| Stdout | Protocol frames only; diagnostics go to `stderr` |
| Child environment | Cleared via `env_clear()`, repopulated from allowlist + opt-in Relay proxy vars only |

## Protocol Change Checklist

- [ ] SDK constants/types in `crates/relay-sdk/src/lib.rs` match host bounds in `crates/relayd/src/process.rs`.
- [ ] Descriptor and handshake manifest validation stay aligned on both sides.
- [ ] Form/output schema changes update host/UI consumers and focused tests together.
- [ ] Affected file(s) in `.opencode/skills/plugin-protocol/references/` are updated in the same diff.
- [ ] `cargo test -p relay-sdk --lib` and `cargo test -p relayd --test kernel` pass (plus `nsh check && nsh build` if frontend schema/variable/condition files changed).
