# Plugin Layout and Templates

Standard crate layout, Cargo setup, descriptor conventions, and module skeletons for every Relay plugin. For descriptor field rules and archive validation constraints, see [wire-protocol.md#descriptor-format](../../plugin-protocol/references/wire-protocol.md#descriptor-format) and [process-lifecycle.md#package-installation-and-removal](../../plugin-protocol/references/process-lifecycle.md#package-installation-and-removal).

## Standard Directory Structure

```text
plugins/relay-plugin-<id>/
├── Cargo.toml                  # Member of root workspace; inherits workspace edition and deps
├── plugin.json                 # relayd discovery descriptor (relative command path)
├── README.md                   # Operator setup, config table, Actions/Triggers/QuickActions, verify cmd
├── AGENTS.md                   # Directory guide with key files, local conventions, verbatim Sync block
├── docs/
│   └── integration.md          # Auth, transport/bounds, reload/state, triggers, errors, test focus
├── src/
│   ├── main.rs                 # Minimal entry point (5–10 lines): serve one plugin handler
│   ├── lib.rs                  # PluginHandler, Instance registry (+ Drop), lifecycle, dispatch
│   ├── manifest.rs             # SSOT: PluginManifest, ID constants, all config/action/output schemas
│   ├── config.rs               # Optional: extract when config parsing/validation grows large
│   ├── api.rs                  # Single-backend client: auth, URL building, pagination, size limits
│   ├── providers/              # Multi-backend alternative to api.rs (mod.rs + <backend>.rs + cli.rs)
│   ├── trigger.rs              # Required when plugin has triggers: polling/WS, dedup, health
│   └── tests.rs                # Unit + scripted local HTTP/WS tests (mounted from lib.rs)
└── tests/
    └── protocol.rs             # Recommended: real-binary stdio test under env_clear()
```

### Structural Rules

| Rule | Good | Bad |
| :--- | :--- | :--- |
| Crate & folder name | `plugins/relay-plugin-<id>/` with `name = "relay-plugin-<id>"` | `plugins/my_plugin/` or `relay-my-plugin` |
| `src/main.rs` | 5–10 lines calling `relay_sdk::serve` | Business logic, manifest, or tests inside `main.rs` |
| `src/manifest.rs` | Dedicated file for every new plugin (SSOT for IDs and schemas) | Schemas and ID literals scattered across `lib.rs` and `api.rs` |
| `src/tests.rs` | Mounted in `src/lib.rs` via `#[cfg(test)] mod tests;` | Hidden inside `api.rs` with ad-hoc `#[path]` attributes |
| Multi-backend code | Split under `src/providers/<name>.rs` behind shared helpers | One monolithic 1,500-line `api.rs` |

## Cargo & Descriptor Conventions

### `Cargo.toml`

Add `"plugins/relay-plugin-<id>"` to `[workspace].members` in root `Cargo.toml`, and inherit shared dependencies from `[workspace.dependencies]` so the workspace keeps one HTTP/TLS/SDK stack.

```toml
[package]
name = "relay-plugin-<id>"
version = "0.1.0"
edition.workspace = true

[dependencies]
anyhow.workspace = true
async-trait.workspace = true
relay-sdk.workspace = true
serde.workspace = true
serde_json.workspace = true
tokio.workspace = true
# Add only when needed:
# reqwest.workspace = true
# tokio-tungstenite.workspace = true
# futures-util.workspace = true
```

### `plugin.json`

Use relative `command` paths only. Never commit a developer's absolute path (such as `/Users/...`).

Workspace development:

```json
{
  "id": "<id>",
  "protocolVersion": 1,
  "hostVersion": "^0.1",
  "command": "../../target/debug/relay-plugin-<id>"
}
```

Self-contained `.tar.gz` release package:

```json
{
  "id": "<id>",
  "protocolVersion": 1,
  "hostVersion": "^0.1",
  "command": "./relay-plugin-<id>"
}
```

## Module Responsibilities & Templates

### `src/main.rs`

```rust
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    relay_sdk::serve(std::sync::Arc::new(
        relay_plugin_example::ExamplePlugin::default(),
    ))
    .await
}
```

### `src/manifest.rs` (SSOT)

Define every identifier once as `pub(crate) const` and import it in `lib.rs`, `api.rs`, `trigger.rs`, and tests:

```rust
use relay_sdk::{ActionDef, PluginManifest, TriggerDef, PROTOCOL_VERSION};
use serde_json::json;

pub(crate) const PLUGIN_ID: &str = "example";
pub(crate) const HOST_VERSION: &str = "^0.1";
pub(crate) const TRIGGER_CREATED: &str = "example.item_created";
pub(crate) const ACTION_GET_ITEM: &str = "example.get_item";
pub(crate) const OPTIONS_PROJECTS: &str = "projects";
pub(crate) const ARTIFACT_ITEM: &str = "example.item";

pub(super) fn describe() -> PluginManifest {
    PluginManifest {
        id: PLUGIN_ID.into(),
        protocol_version: PROTOCOL_VERSION,
        host_version: HOST_VERSION.into(),
        r#type: None, // Set Some(PluginType::Ai) only for AI harness plugins.
        name: "Example".into(),
        config_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {},
            "required": []
        }),
        triggers: vec![TriggerDef {
            id: TRIGGER_CREATED.into(),
            name: "Item created".into(),
            output_schema: Some(json!({ "type": "object", "properties": {} })),
        }],
        actions: vec![ActionDef {
            id: ACTION_GET_ITEM.into(),
            name: "Get item".into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {},
                "required": []
            }),
            output_schema: Some(json!({ "type": "object", "properties": {} })),
        }],
        quick_actions: vec![],
    }
}
```

### `src/lib.rs` (Instance Registry Pattern)

```rust
mod api;
mod manifest;
mod trigger;

use anyhow::{anyhow, ensure, Result};
use async_trait::async_trait;
use relay_sdk::{ExecuteContext, ExecuteOutput, PluginHandler, PluginManifest, TriggerEmitter};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};
use tokio::{sync::Mutex, task::JoinHandle};

struct Instance {
    api: Arc<api::Api>,
    task: JoinHandle<()>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct ExamplePlugin {
    instances: Mutex<HashMap<String, Instance>>,
}

#[async_trait]
impl PluginHandler for ExamplePlugin {
    fn describe(&self) -> PluginManifest {
        manifest::describe()
    }

    async fn start_instance(
        &self,
        instance_id: &str,
        config: Value,
        emitter: TriggerEmitter,
    ) -> Result<()> {
        self.start_instance_with_timeout(instance_id, config, None, emitter)
            .await
    }

    async fn start_instance_with_timeout(
        &self,
        instance_id: &str,
        config: Value,
        timeout_seconds: Option<u64>,
        emitter: TriggerEmitter,
    ) -> Result<()> {
        // Parse config and perform startup/identity check before registering.
        let api = Arc::new(api::Api::open(config, timeout_seconds).await?);
        let mut instances = self.instances.lock().await;
        ensure!(!instances.contains_key(instance_id), "instance already running");
        let task = tokio::spawn(trigger::run(api.clone(), instance_id.to_owned(), emitter));
        instances.insert(instance_id.to_owned(), Instance { api, task });
        Ok(())
    }

    async fn stop_instance(&self, instance_id: &str) -> Result<()> {
        if let Some(mut instance) = self.instances.lock().await.remove(instance_id) {
            instance.task.abort();
            let _ = (&mut instance.task).await;
        }
        Ok(())
    }

    async fn execute(&self, ctx: ExecuteContext) -> Result<ExecuteOutput> {
        let api = self
            .instances
            .lock()
            .await
            .get(&ctx.instance_id)
            .ok_or_else(|| anyhow!("instance not running"))?
            .api
            .clone();
        // Registry lock is released before any network/IO .await.
        api.execute(&ctx).await
    }
}

#[cfg(test)]
mod tests;
```

Note: implement `start_instance_with_timeout` whenever the plugin performs long-running `options` or `execute` work (such as CLI/subprocesses) so it honors the host's per-instance timeout budget.

### Required Plugin Documentation

| File | Required Sections |
| :--- | :--- |
| `README.md` | Local build/run, `plugin.json` note, Configuration table, Actions/Triggers/QuickActions tables, Reference links, Verification command |
| `docs/integration.md` | Configuration & auth, Transport & limits, Reload & instance state, Trigger state & health, Action output & error classification, Test focus |
| `AGENTS.md` | Overview, Directory Structure (commented tree), Key Files table, Conventions, Docs index, verbatim `## Sync` block |
| Root `AGENTS.md` | Add one line under `## Maintained plugins` |

Every plugin `AGENTS.md` must end with this exact block:

```markdown
## Sync

This file is maintained as the directory scope changes. When files in this directory are added, modified, or deleted (components, logic units, utilities, constants, etc.), update this file's directory structure, key files, and conventions to keep the documentation in sync with the code.
```
