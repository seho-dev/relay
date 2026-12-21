# Relay Architecture Specification

## 1. Overall Architecture
Relay is a microkernel, plugin-driven automation workbench. The core kernel handles only event routing, variable evaluation, state persistence, and manual approval gates, with zero coupling to any specific platform or model logic. The system is physically decoupled into two layers:
- **Backend Microkernel (`relayd`)**: A single Rust binary combining the workflow engine, SQLite persistence, plugin registry, and Poem HTTP/WS server, statically hosting the Web bundle via `rust-embed`.
- **Cross-Platform Presentation Layer (`apps/relay-ui`)**: A single NSH (`longbridge/nsh`) TSX codebase compiled into both a native desktop app and static Web assets. All clients communicate with `relayd` strictly over HTTP/WS, with zero heavy OS logic on the UI side.

## 2. `RelayPlugin` Isolation Boundary
All plugins interact with the kernel exclusively through a unified async trait defined in `relay-sdk`. Depending on or accessing `relayd` internals is strictly forbidden:

```rust
#[async_trait]
pub trait RelayPlugin: Send + Sync {
    fn describe(&self) -> PluginManifest;
    async fn start_instance(&self, instance_id: &str, config: Value, emitter: TriggerEmitter) -> Result<()>;
    async fn stop_instance(&self, instance_id: &str) -> Result<()>;
    async fn resolve_options(&self, instance_id: &str, source: &str, form_state: Value) -> Result<Vec<SelectOption>> {
        Ok(vec![])
    }
    async fn execute(&self, ctx: ExecuteContext) -> Result<ExecuteOutput>;
}
```

- **Compile-Time Isolation**: Plugin crates may only depend on `relay-sdk` and their own required libraries; access to kernel state or database handles is prohibited.
- **Transport-Agnostic Hosting**: The kernel dispatches plugins uniformly via `HashMap<PluginId, Arc<dyn RelayPlugin>>`, natively supporting both in-process plugins and external process proxies (e.g., `StdioPluginProxy`).
- **Thin Waist Model**: The kernel defines no domain-specific interfaces, maintaining only four collaboration primitives: `Trigger`, `Action`, `QuickAction`, and `ContextArtifact`.
- **Native Multi-Instance**: Each plugin is loaded once and manages isolated configurations and credentials by `InstanceId`. Config changes hot-reload only the affected instance (`stop_instance` + `start_instance`).

## 3. Data Model & Engine Rules
- **Three Core SQLite Tables** (do not over-normalize):
  1. `plugin_instances`: plugin ID, instance name, config JSON (with encrypted secrets), and enabled state.
  2. `workflows`: declarative workflow JSON (trigger, linear step list, per-step `executionMode: "auto" | "manual"`).
  3. `runs`: run status, step inputs/outputs, editable `resolvedConfig` draft snapshot for paused steps, live logs, and accumulated `ContextArtifact` bag.
- **Execution Rules**: Evaluate `{{...}}` templates with `minijinja` and support `when` short-circuit conditions. On `manual` steps, persist the evaluated `resolvedConfig` snapshot before pausing; user edits apply strictly to the current run and never mutate the original workflow definition.

## 4. NSH Frontend Rules
- **No Web/DOM Ecosystem Libraries**: NSH runs in an embedded sandbox (no DOM, no Node runtime). Never install React, AntD, Radix, or any npm UI library.
- **Base Controls & Generic `SchemaForm`**: Build `apps/relay-ui/src/ui/` on `nsh/base` + Tailwind utility classes and shadcn semantic tokens. Render instance configs, step parameters, paused drafts, and quick actions declaratively via a unified `SchemaForm`.
- **Three Core Views**: `Plugins` (multi-instance management), `Workflows` (linear step builder and gate toggles), and `Runs` (three-column task inbox, live log stream, and artifact-activated quick action bar).

## 5. Architectural Non-Goals
- Zero model SDKs and zero platform-specific business logic in the kernel.
- Zero custom frontend code per plugin; all UI is driven declaratively by JSON Schema and `resolve_options`.
- No freeform DAG canvas or complex loop engine.

## 6. Verification Commands
Both checks must pass before every commit:
- **Rust Backend**: `cargo check --workspace && cargo test --workspace`
- **NSH Frontend (`apps/relay-ui`)**: `nsh check && nsh build`
