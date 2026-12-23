# relayd

## Overview

Kernel crate and binary: plugin process management, workflow and manual-gate execution, three-table SQLite persistence, and the Poem HTTP/WebSocket surface. Every plugin call goes through one stdio child process per plugin; no platform or model logic lives here.

## Directory Structure

```text
crates/relayd/src/
├── lib.rs        # Kernel state, startup restore, run recovery, event bus
├── main.rs       # Env config, loopback check, signal-driven shutdown
├── process.rs    # Descriptor validation, child launch, JSON-RPC client
├── instances.rs  # Instance CRUD, enabled intent, secret encrypt/redact
├── workflow.rs   # Workflow CRUD, step and trigger validation
├── engine.rs     # Run steps, manual approval, quick actions, log caps
├── template.rs   # Strict minijinja resolution and conditions
├── store.rs      # SQLite tables, AES-256-GCM secret handling
├── operations.rs # Admission control and shutdown drain
├── model.rs      # Wire records and status enums
├── web.rs        # Poem routes, WebSocket stream, embedded assets
├── docs/         # process-lifecycle.md, execution-state.md
└── AGENTS.md     # This directory guide
```

## Key Files

| Responsibility | File | Notes |
| :--- | :--- | :--- |
| Process lifecycle | `process.rs` | The only module that spawns or kills a plugin |
| Run execution | `engine.rs` | Owns step and quick-action status transitions |
| Persistence | `store.rs` | The only module that writes SQL |
| Admission | `operations.rs` | Wraps the admitted instance and run operations |

## Conventions

- **Status values**: Define run, step, quick-action, plugin, and instance statuses in `model.rs` only; runtime code must not spell status strings.
- **Plugin access**: Route every plugin call through `process::PluginClient`; never spawn a child or speak the protocol elsewhere.
- **Persistence**: Use `store::Store` for every read and write with the table set fixed at three.
- **Operations**: Run instance save, delete, and toggle, and run start, resume, and quick action inside `operations::Operations::run`.
- **Secrets**: Encrypt only schema fields marked `x-widget: secret`, and redact them before returning configuration.

## Docs index

| Document | Scope |
| :--- | :--- |
| [process-lifecycle.md](docs/process-lifecycle.md) | Discovery, launch, invalidation, runtime state, shutdown |
| [execution-state.md](docs/execution-state.md) | Run records, status rules, recovery, approval, persistence |

## Sync

This file is maintained as the directory scope changes. When files in this directory are added, modified, or deleted (components, logic units, utilities, constants, etc.), update this file's directory structure, key files, and conventions to keep the documentation in sync with the code.
