# Mattermost plugin

Use Mattermost channels, threads, mentions, and reactions in Relay workflows. One child process serves every Mattermost instance.

## Run locally

From the repository root, build with `cargo build -p relay-plugin-mattermost`, then [start the host](../../crates/relayd/README.md). Use `mattermost` as the `pluginId` when creating an instance.

`plugin.json` sits next to the sources and points at the workspace target directory:

```json
{"id":"mattermost","protocolVersion":1,"hostVersion":"^0.1","command":"../../target/debug/relay-plugin-mattermost"}
```

With a custom Cargo target directory, change `command` to the absolute path of the built executable.

## Configuration

| Field | Required | Notes |
| :--- | :--- | :--- |
| `baseUrl` | yes | Full Mattermost URL, including any installation subpath. HTTPS, or HTTP only on loopback; no credentials, query, or fragment. |
| `authMode` | yes | `pat` or `password`. |
| `token` | with `pat` | Personal access token. Recommended, especially with SSO/MFA. The host encrypts it at rest. |
| `loginId`, `password` | with `password` | Login name and password. The host encrypts the password at rest. |

```json
{"baseUrl":"https://chat.example.com/mattermost","authMode":"pat","token":"YOUR_PAT"}
```

Supply credentials for only one mode. Use a PAT if your account requires SSO or MFA; the server must allow personal access tokens for that account. Never configure TOTP seeds, one-time codes, or session tokens.

## Actions

| ID | Parameter | Purpose |
|---|---|---|
| `mattermost.get_channel` | `channelId` | Get a channel |
| `mattermost.list_team_channels` | `teamId` | List channels you joined in a team |
| `mattermost.get_thread` | `postId` | Get a message thread |

IDs are 26 lowercase alphanumeric characters. Actions are read-only and respect the account's permissions.

## Triggers

- `mattermost.mentioned`: a `posted` event whose mentions contain the current user ID and whose author is someone else.
- `mattermost.reaction_added`: any user adds a reaction, including the authenticated user, confirmed by a REST lookup that the target post is the user's own.

Triggers receive live events only; missed events are not backfilled. See [integration details](docs/integration.md) for trigger payloads and limits.

## Reference

- [SDK quickstart](../../crates/relay-sdk/README.md): build and load a plugin.
- [Host API](../../crates/relayd/README.md): configuration, workflow, and run endpoints.

## Verification

```bash
cargo test -p relay-plugin-mattermost
```
