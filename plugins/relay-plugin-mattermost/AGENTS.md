# relay-plugin-mattermost

## Overview

Mattermost plugin: one child process serves every Mattermost instance, and each instance authenticates on its own and keeps one background WebSocket worker for mention and reaction triggers while exposing read-only channel and thread Actions. It depends on `relay-sdk` and its own libraries only.

## Directory Structure

```text
plugins/relay-plugin-mattermost/
├── src/
│   ├── lib.rs          # PluginHandler implementation and instance registry
│   ├── main.rs         # Entry point: serve one MattermostPlugin
│   ├── manifest.rs     # Manifest, config schema, action schemas, trigger ids
│   ├── api.rs          # REST client, session handling, body limits
│   ├── trigger.rs      # WebSocket worker, event filtering, listener health
│   └── tests.rs        # Scripted HTTP and WebSocket server tests
├── docs/
│   └── integration.md  # Configuration, auth, reload, triggers, output, tests
├── plugin.json         # Descriptor consumed by relayd discovery
├── AGENTS.md           # This directory guide
└── README.md           # Operator-facing action and trigger guide
```

## Key Files

| Responsibility | File | Notes |
| :--- | :--- | :--- |
| Manifest and schemas | `manifest.rs` | Single source of the action and trigger ids |
| REST and session | `api.rs` | Authentication, renewal, size limits |
| Trigger source | `trigger.rs` | WebSocket worker, event filtering, health reporting |
| Instance lifecycle | `lib.rs` | Start, stop, and Action dispatch |

## Conventions

- **Action ids**: Keep them prefixed `mattermost.` and in sync with `manifest.rs` and the dispatch match in `lib.rs`.
- **Auth modes**: `pat` and `password` take mutually exclusive fields; `password` mode is only for servers without SSO or MFA.
- **Base URL**: Accept HTTPS, plus HTTP on loopback only; reject credentials, query, and fragment.
- **Output size**: Check the serialized output against the 512 KiB cap and the body against the 128 KiB cap.
- **Secrets**: Read the token and password from the instance configuration only and never print remote text, frames, or credentials.

## Docs index

| Document | Scope |
| :--- | :--- |
| [integration.md](docs/integration.md) | Configuration, authentication, reload, trigger state, Action output, test focus |
| [README.md](README.md) | Operator-facing Action and trigger guide |

## Sync

This file is maintained as the directory scope changes. When files in this directory are added, modified, or deleted (components, logic units, utilities, constants, etc.), update this file's directory structure, key files, and conventions to keep the documentation in sync with the code.
