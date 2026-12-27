# relayd

## Overview

Kernel crate and binary: plugin process management, workflow and manual-gate execution, three-table SQLite persistence, and the Poem HTTP/WebSocket surface. Every plugin call goes through one stdio child process per plugin; no platform or model logic lives here.

## Directory Structure

```text
crates/relayd/src/
├── lib.rs        # Kernel state, startup restore, run recovery, event bus
├── main.rs       # Env config, loopback check, signal-driven shutdown
├── process.rs    # Descriptor validation, child launch, JSON-RPC client
├── plugins.rs    # Kernel plugin lookup, status, installation, and removal
├── install_archive.rs # Bounded .tar.gz extraction and package validation
├── installations.rs  # Single plugin directory, installation, and removal on restart
├── instances.rs  # Instance CRUD, enabled intent, secret encrypt/redact
├── workflow.rs   # Workflow CRUD, step and trigger validation
├── engine.rs     # Run steps, rerun, manual approval, quick actions, log caps
├── template.rs   # Strict minijinja resolution and conditions
├── store.rs      # SQLite tables, AES-256-GCM secret handling
├── settings.rs   # Daemon global JSON settings (<RELAY_DATA_DIR>/settings.json)
├── proxy.rs      # Runtime interpretation and validation of proxy settings
├── operations.rs # Admission control and shutdown drain
├── model.rs      # Wire records and status enums
├── web.rs        # Poem routes, WebSocket stream, embedded assets
├── docs/         # execution-state.md
└── AGENTS.md     # This directory guide
```

## Key Files

| Responsibility | File | Notes |
| :--- | :--- | :--- |
| Process lifecycle | `process.rs` | The only module that spawns or kills a plugin |
| Plugin packages | `install_archive.rs`, `installations.rs` | Disk-backed; do not add a SQLite table or launch plugins here |
| Run execution | `engine.rs` | Owns step and quick-action status transitions |
| Persistence | `store.rs` | The only module that writes SQL |
| Global settings | `settings.rs` | Owns `<RELAY_DATA_DIR>/settings.json`; not SQLite |
| Proxy behavior | `proxy.rs` | Runtime interpretation and validation of `proxy.url` and `proxy.plugins` |
| Admission | `operations.rs` | Wraps the admitted instance and run operations |

## Conventions

- **Status values**: Define run, step, quick-action, plugin, and instance statuses in `model.rs` only; runtime code must not spell status strings.
- **Plugin access**: Route every plugin call through `process::PluginClient`; never spawn a child or speak the protocol elsewhere.
- **Persistence**: Use `store::Store` for SQLite reads and writes with the table set fixed at three. Daemon global settings live in `settings.rs` at `<RELAY_DATA_DIR>/settings.json`, not in SQLite; `proxy.rs` interprets and validates proxy settings.
- **Operations**: Run instance save, delete, and toggle, and run start, resume, rerun, and quick action inside `operations::Operations::run`.
- **Installations**: Use `operations::Operations::run` for disk mutations and the instance lock for the removal check.
- **Secrets**: Encrypt only schema fields marked `x-widget: secret`, and redact them before returning configuration.
- **App compatibility**: `GET /api/version?requirement=<Cargo SemVer requirement>` returns the running daemon's `version` and a `compatible` boolean. Missing or invalid requirements return 400.
- **Protocol sync**: Whenever plugin discovery, descriptor validation, env allowlist, proxy injection, package rules, or supervision behavior changes, update [`plugin-protocol`](../../../.opencode/skills/plugin-protocol/SKILL.md) in the same change.

## Docs index

| Document | Scope |
| :--- | :--- |
| [plugin-protocol](../../../.opencode/skills/plugin-protocol/SKILL.md) | Authoritative living contract index and auto-sync matrix |
| [process-lifecycle.md](../../../.opencode/skills/plugin-protocol/references/process-lifecycle.md) | Discovery, launch, invalidation, runtime state, shutdown |
| [execution-state.md](docs/execution-state.md) | Run records, status rules, recovery, approval, persistence |

## Sync

This file is maintained as the directory scope changes. When files in this directory are added, modified, or deleted (components, logic units, utilities, constants, etc.), update this file's directory structure, key files, and conventions to keep the documentation in sync with the code.
