# Relay

Relay is a lightweight, plugin-first workbench for human-in-the-loop workflows. A small host kernel coordinates work; standalone plugins connect to external services.

## Run locally

```bash
cargo build --workspace
RELAY_PLUGIN_DIR="$PWD/plugins" cargo run -p relayd
```

Default address: `http://127.0.0.1:3000`.

## Rust checks

To enable the optional formatting hook for a trusted clone, run `git config --local core.hooksPath .githooks`. The hook checks the working tree without modifying files or staging. See [AGENTS.md](AGENTS.md#verification-and-agents) for the workspace checks to run locally.

## How Relay compares

| Dimension | Relay | Zapier | Make | n8n |
| :--- | :--- | :--- | :--- | :--- |
| Positioning | Lightweight, plugin-first, human-in-the-loop workbench | Hosted app automation | Hosted visual integration and data orchestration | Flexible node-based workflow platform |
| Deployment | Local host today; NSH desktop client and self-hosted web UI planned | Hosted cloud service | Hosted cloud service with an optional [on-premises connector](https://help.make.com/on-premise-agent) | Cloud or self-hosted |
| Workflow interaction | Ordered steps with automatic or manual execution per step; stacked cards planned | Step-based editor | Visual scenario canvas | Node-based canvas |
| Human review | Pause at manual steps, edit inputs for that run, and invoke quick actions from the run | [Approval and data collection](https://help.zapier.com/hc/en-us/articles/38733184458765-Use-Human-in-the-Loop-to-pause-Classic-Zaps-pending-human-review), including reviewer edits | [Approval paths](https://www.make.com/blog/human-in-the-loop) built with modules, webhooks, or integrations | Wait and form nodes, plus [approval for AI tool calls](https://docs.n8n.io/advanced-ai/human-in-the-loop-tools/) |
| Extensions | Independent plugins with multiple instances for separate accounts or environments | App integrations | Apps and modules | Built-in and community nodes |
| Cost | MIT licensed, no per-run charges | Task-based billing ([pricing](https://zapier.com/pricing)) | Usage credits, typically per operation ([credits](https://help.make.com/credits)) | Free self-hosted [Community Edition](https://docs.n8n.io/deploy/host-n8n/community-edition-features); paid plans meter [executions](https://docs.n8n.io/build/understand-workflows/understand-executions) |

Third-party services may charge separately.

## Where to look

- [`crates/relayd`](crates/relayd/README.md): the host kernel — running it and calling its API.
- [`crates/relay-sdk`](crates/relay-sdk/README.md): the plugin contract — writing a plugin.
- Maintained plugins: [ACP](plugins/relay-plugin-acp/README.md), [GitLab](plugins/relay-plugin-gitlab/README.md), [Mattermost](plugins/relay-plugin-mattermost/README.md), and [Demo](plugins/relay-plugin-demo/README.md).
