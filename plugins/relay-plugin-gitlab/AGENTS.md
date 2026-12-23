# relay-plugin-gitlab

## Overview

GitLab plugin: one child process serves every GitLab instance, and each instance polls its own To-Do list for mentions and assignments while exposing issue and discussion Actions over the GitLab REST API v4. It depends on `relay-sdk` and its own libraries only.

## Directory Structure

```text
plugins/relay-plugin-gitlab/
├── src/
│   ├── lib.rs          # PluginHandler implementation and instance registry
│   ├── main.rs         # Entry point: serve one GitLabPlugin
│   ├── manifest.rs     # Manifest, config schema, action schemas, trigger ids
│   ├── api.rs          # REST client, pagination, write-outcome rules
│   ├── trigger.rs      # To-Do polling, dedup window, listener health
│   └── tests.rs        # Scripted HTTP server tests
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
| REST calls | `api.rs` | The only module that builds GitLab URLs |
| Trigger source | `trigger.rs` | Polling loop, dedup window, health reporting |
| Instance lifecycle | `lib.rs` | Start, stop, and Action dispatch |

## Conventions

- **Action ids**: Keep them prefixed `gitlab.` and in sync with `manifest.rs` and the dispatch match in `api.rs`.
- **Write uncertainty**: A write that may have landed returns `relay_sdk::UncertainExecution`; reads and definitively rejected writes return ordinary errors.
- **Base URL**: Accept HTTPS, plus HTTP on loopback only; reject credentials, query, and fragment.
- **Output size**: Check the serialized output against the 256 KiB cap before returning it.
- **Secrets**: Read the token from the instance configuration only and send it in the `PRIVATE-TOKEN` header.

## Docs index

| Document | Scope |
| :--- | :--- |
| [integration.md](docs/integration.md) | Configuration, authentication, reload, trigger state, Action output, test focus |
| [README.md](README.md) | Operator-facing Action and trigger guide |

## Sync

This file is maintained as the directory scope changes. When files in this directory are added, modified, or deleted (components, logic units, utilities, constants, etc.), update this file's directory structure, key files, and conventions to keep the documentation in sync with the code.
