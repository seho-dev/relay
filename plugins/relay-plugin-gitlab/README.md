# GitLab plugin

Use GitLab issues and discussions in Relay workflows. One child process serves every GitLab instance.

## Run locally

From the repository root, build with `cargo build -p relay-plugin-gitlab`, then [start the host](../../crates/relayd/README.md). Use `gitlab` as the `pluginId` when creating an instance.

`plugin.json` sits next to the sources and points at the workspace target directory:

```json
{"id":"gitlab","protocolVersion":1,"hostVersion":"^0.1","command":"../../target/debug/relay-plugin-gitlab"}
```

With a custom Cargo target directory, change `command` to the absolute path of the built executable.

## Configuration

| Field | Required | Notes |
| :--- | :--- | :--- |
| `baseUrl` | yes | Full GitLab URL, including any installation subpath (for example `https://example.com/gitlab`). HTTPS, or HTTP only on loopback; no credentials, query, or fragment. |
| `token` | yes | Personal access token. `read_api` for reading, `api` for writing. The host encrypts it at rest. |
| `pollIntervalSeconds` | no | Defaults to 60, accepted range 10–3600. |

```json
{"baseUrl":"https://example.com/gitlab","token":"YOUR_PAT"}
```

GitLab web username/password login is not supported.

## Actions

| ID | Parameters | Scope |
|---|---|---|
| `gitlab.get_issue` | `projectId`, `issueIid` | `read_api` |
| `gitlab.create_issue_note` | `projectId`, `issueIid`, `body` | `api` |
| `gitlab.get_discussion` | `projectId`, `issueIid`, `discussionId` | `read_api` |
| `gitlab.reply_discussion` | `projectId`, `issueIid`, `discussionId`, `body` | `api` |
| `gitlab.add_discussion_reaction` | `projectId`, `issueIid`, `discussionId`, `name` | `api` |

## Triggers

- `gitlab.mentioned`: GitLab created a To-Do for a mention in an issue description or comment.
- `gitlab.assigned`: GitLab created a To-Do for an issue that someone else assigned to you.

To-Dos are read-only and history is not replayed. See [integration details](docs/integration.md) for trigger payloads and limits.

## Reference

- [SDK quickstart](../../crates/relay-sdk/README.md): build and load a plugin.
- [Host API](../../crates/relayd/README.md): configuration, workflow, and run endpoints.

## Verification

```bash
cargo test -p relay-plugin-gitlab
```
