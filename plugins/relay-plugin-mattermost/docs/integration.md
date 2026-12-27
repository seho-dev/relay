# Mattermost Integration

Scope: how the Mattermost plugin authenticates, listens, and what it emits. The operator-facing Action and trigger tables live in the [plugin README](../README.md).

## Configuration and authentication

| Field | Required | Rules |
| :--- | :--- | :--- |
| `baseUrl` | yes | Full Mattermost origin including any installation subpath; HTTPS, or HTTP only on loopback; no credentials, query, or fragment |
| `authMode` | yes | `pat` or `password` |
| `token` | with `pat` | Personal access token; must not be combined with `loginId` or `password` |
| `loginId` | with `password` | Login identifier |
| `password` | with `password` | Password; use a PAT when SSO or MFA is enabled |

- The schema marks `token` and `password` as secret widgets, so the host encrypts them at rest. `loginId` is stored as plain configuration.
- Never configure TOTP seeds, one-time codes, or session tokens.
- PAT mode confirms the identity with `GET /users/me` and uses the token for every request.
- Password mode posts `login_id` and `password` to `/users/login`, reads the session token from the `Token` response header, and keeps that token in process memory only.
- The client follows no redirects and uses a 3 second timeout with a 2 second connect timeout. A response body is capped at 128 KiB and the serialized output at 512 KiB.
- Errors report the local summary or the HTTP status only. The remote error body and the credentials are never included.

## Transport

- REST uses `reqwest` and the WebSocket client uses `tokio-tungstenite`. Both use rustls with the system CA roots, so a self-hosted deployment can manage its certificates through the system trust store without disabling TLS verification.
- No dedicated Mattermost SDK and no second REST client are pulled in.
- The server must support the Mattermost API v4 and the user WebSocket.

## Reload and instance state

- A configuration change is applied by the host stopping the instance and starting it again. The plugin has no in-process reload path.
- The session token, the user id, and the WebSocket worker live in memory only, so a restarted instance authenticates again from scratch.
- Starting an instance authenticates inside a 3 second deadline. If that fails, the instance does not start.
- Stopping aborts the WebSocket worker and drops the instance. An Action for an unknown instance fails.

### Session renewal

- A definitive REST 401 in password mode triggers one re-authentication. PAT mode never re-authenticates; an expired PAT reports an error asking for a new token.
- A renewal rejected within 60 seconds of the login, a renewal that fails, or a session whose user id changes stops the worker and reports listener health `failed`.
- The failure is latched until the instance restarts, which avoids password lockout loops.

## Trigger state

- The instance keeps one WebSocket worker connected to `/api/v4/websocket` and authenticates with a challenge. The token never appears in the URL.
- The worker sends a ping every 20 seconds and treats 60 seconds without any incoming frame as a dead connection.
- A disconnect or a temporary authentication failure reports `degraded` and reconnects with an exponential backoff from 1 to 60 seconds, reset after a connection that lasted at least 60 seconds.
- A successful WebSocket authentication reports `healthy`; the first report before connecting is `starting`. Only status changes are reported.
- `mattermost.mentioned` fires for a `posted` event whose mentions contain the current user id and whose author is somebody else.
- `mattermost.reaction_added` fires when any user reacts, including the authenticated user, and only after a REST `GET /posts/{postId}` confirms that the post belongs to the current user.
- The payload carries `postId`, `channelId`, `rootId` (an empty string for a root post), `userId`, and the original `post`. A reaction also carries the original `reaction` and `actorUserId`.
- Events that are invalid, invisible, or oversized are dropped. There is no history pull, cache, webhook, or database, and gaps are not backfilled.

## Action output

| Action | Method | Notes |
| :--- | :--- | :--- |
| `mattermost.get_channel` | GET | `/channels/{channelId}` |
| `mattermost.list_team_channels` | GET | `/users/me/teams/{teamId}/channels` |
| `mattermost.get_thread` | GET | `/posts/{postId}/thread` |

- Each Action takes exactly one parameter, a 26 character lowercase alphanumeric id.
- Actions are read-only and return the raw REST JSON. Artifacts are always empty.
- The channel list holds the channels the current user joined in that team. Permissions are never bypassed and there is no pagination parameter.
- An oversized response fails instead of being truncated.

## Test focus

`src/tests.rs` drives a raw TCP server plus a WebSocket server and pins the behaviour that matters:

- Configuration rejection for unsafe URLs and for mixed authentication modes.
- The PAT and the password login request shapes and the `Token` header handling.
- Refusal of redirects and of remote error bodies in error messages.
- Mention and reaction filtering, including the own-post and the own-actor exclusions.
- Password renewal, its success path, and the latched failure.
- WebSocket authentication, reconnection, ping and pong, and the instance stop.
