# Relay

Relay is a plugin-friendly workflow application. The host runs workflows; plugins connect to external services.

## Core concepts

- **Plugin and instance**: A plugin defines triggers and actions. An instance is one configured connection to that plugin; its saved `enabled` setting is separate from its runtime status.
- **Workflow and run**: A workflow defines ordered steps and an optional trigger. A run records one execution, including any manual approval.

## Packages

- [`relayd`](crates/relayd/src/AGENTS.md): Host kernel, workflow execution, storage, and the local API.
- [`relay-sdk`](crates/relay-sdk/AGENTS.md): Shared contract and runtime for building plugins.

## Skills

- [`plugin-protocol`](.opencode/skills/plugin-protocol/SKILL.md): Authoritative plugin-host wire contract, form/output schemas, SDK runtime, and host process lifecycle. Update in the same change whenever the contract evolves.
- [`plugins`](.opencode/skills/plugins/SKILL.md): Relay plugin authoring guidelines (zero hardcoded env/data, unified layout, extensibility, and complete Action/Trigger schemas for composition).

## Maintained plugins

- [AI](plugins/relay-plugin-ai/README.md): Native harness text prompts and project-task dispatch.
- [GitLab](plugins/relay-plugin-gitlab/README.md): Issue actions and To-Do triggers.
- [Mattermost](plugins/relay-plugin-mattermost/README.md): Channel and thread actions, mentions, and reactions.
- [Demo](plugins/relay-plugin-demo/README.md): A reference plugin for local development and tests.

## Boundaries

- Keep platform logic in standalone plugins that use the SDK, not host internals. Use only `RELAY_PLUGIN_DIR` for plugins, whether uploaded or copied manually. Installation and removal take effect on restart. Do not add Git fetching or source builds to the installer without changing its scope.
- Persistence, secrets, and the unauthenticated, loopback-only API are specified in the [relayd docs](crates/relayd/src/docs/execution-state.md) and the [process lifecycle](.opencode/skills/plugin-protocol/references/process-lifecycle.md).
- Keep workflows linear. Any future NSH UI uses only the host's HTTP/WebSocket API and renders forms from plugin schemas. No production UI bundle ships today; avoid DOM, React, or npm UI dependencies in the NSH sandbox.
- Use the shared [form schema contract](.opencode/skills/plugin-protocol/references/wire-protocol.md#form-schemas) for plugin instance, action, and quick-action forms. Update the [`plugin-protocol`](.opencode/skills/plugin-protocol/SKILL.md) skill and focused verification when adding or changing protocol or form schema semantics.
- No custom per-plugin frontend and no model SDK in the kernel. Do not claim an `apps/relay-ui` bundle; none ships.

## Verification and agents

- Before committing: `cargo check --workspace && cargo test --workspace`.
- Focused backend checks: `cargo test -p relay-sdk --lib` and `cargo test -p relayd --test kernel` (builds and runs a real protocol fixture automatically).
- For frontend changes: `nsh check && nsh build` from the actual frontend root.
- Route documentation to `doc` and test work to `test`.
