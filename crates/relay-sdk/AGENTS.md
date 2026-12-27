# relay-sdk

## Overview

Plugin contract crate: the JSON-RPC 2.0 envelope, the shared data types, and the plugin-side `serve` runtime. It defines what a plugin may send and receive and owns no host logic; the host reuses its types and its framing codec.

## Directory Structure

```text
crates/relay-sdk/
├── src/
│   └── lib.rs              # Wire types, frame codec, serve runtime, PluginHandler
├── README.md               # Developer onboarding for plugin authors
├── AGENTS.md               # This directory guide
└── Cargo.toml              # Crate manifest
```

## Conventions

- **Stdout**: Protocol frames only; diagnostics go to stderr.
- **Framing**: One newline-terminated JSON object per frame, at most `MAX_FRAME_BYTES` including the newline.
- **Writing**: Route every outgoing frame through the single writer task; never write to stdout directly.
- **Error codes**: Keep the list in [wire-protocol.md](../../.opencode/skills/plugin-protocol/references/wire-protocol.md) and the `serve` mapping in sync.
- **Protocol sync**: Whenever wire types, methods, notifications, bounds, manifest fields, or error codes change here, update [`plugin-protocol`](../../.opencode/skills/plugin-protocol/SKILL.md) in the same change.
- **Uncertainty**: Return `UncertainExecution` only when the action outcome is genuinely unknown.
- **Scope**: Trigger and health notifications must name the instance that produced them.

## Docs index

| Document | Scope |
| :--- | :--- |
| [plugin-protocol](../../.opencode/skills/plugin-protocol/SKILL.md) | Authoritative living contract index and auto-sync matrix |
| [wire-protocol.md](../../.opencode/skills/plugin-protocol/references/wire-protocol.md) | Published wire contract: frames, methods, notifications, error codes, descriptor constraints |
| [wire-runtime.md](../../.opencode/skills/plugin-protocol/references/wire-runtime.md) | Runtime internals, bounds, and where to change the protocol |
| [plugins](../../.opencode/skills/plugins/SKILL.md) | Standalone Relay plugin authoring guidelines |
| [README.md](README.md) | Plugin onboarding: dependency, handler duties, descriptor |

## Sync

This file is maintained as the directory scope changes. When files in this directory are added, modified, or deleted (components, logic units, utilities, constants, etc.), update this file's directory structure, key files, and conventions to keep the documentation in sync with the code.
