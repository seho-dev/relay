# GitLab Integration

Scope: how the GitLab plugin is configured, authenticated, refreshed, and what it emits. The operator-facing Action and trigger tables live in the [plugin README](../README.md).

## Configuration and authentication

| Field | Required | Rules |
| :--- | :--- | :--- |
| `baseUrl` | yes | Full GitLab origin including any installation subpath; HTTPS, or HTTP only on loopback; no credentials, query, or fragment |
| `token` | yes | Personal access token, sent as the `PRIVATE-TOKEN` header |
| `pollIntervalSeconds` | no | Defaults to 60; accepted range 10–3600 |

- The schema marks `token` as a secret widget, so the host encrypts it at rest. The plugin receives the plain value only when the instance starts or an Action runs.
- Reading needs the `read_api` scope; notes, replies, and reactions need `api`. GitLab web username and password login is not supported.
- The client follows no redirects, retries nothing, and uses a 3 second request timeout with a 2 second connect timeout. A response body is capped at 1 MiB.
- HTTP 429 is reported as a rate limit error that carries the `Retry-After` delay, clamped to 10–3600 seconds.

## Reload and instance state

- A configuration change is applied by the host stopping the instance and starting it again. The plugin has no in-process reload path.
- Each instance keeps its API client and its polling task in memory only. The scan floor and the dedup set are not persisted, so a restarted instance begins from a fresh baseline.
- Starting an instance resolves the identity with `GET /user` inside a 4 second deadline. If that fails, the instance does not start.
- Stopping aborts the polling task and drops the instance. An Action for an unknown instance fails.

## Trigger state

- The plugin polls `GET /todos` for the `pending` and `done` states with `type=Issue`. It only reads To-Dos and never completes one for you.
- The first scan only establishes a baseline. It emits nothing and does not replay history.
- Later scans read the increment above the current floor plus a short overlap window of the last three scans, and emit only To-Do ids that were not seen before.
- Only To-Dos whose author is not the authenticated user and whose target is an issue produce events: `mentioned` and `directly_addressed` map to `gitlab.mentioned`, `assigned` maps to `gitlab.assigned`.
- The payload carries `todoId`, `projectId`, `issueIid`, `issueId`, `authorId`, and `action`.
- A scan is capped at 100 pages and 5000 tracked ids. Exceeding either bound drops the overlap window and reports the listener as degraded, so events inside that window can be missed.
- Listener health starts as `starting`, becomes `healthy` after a successful poll, and turns `degraded` on a failed request, an exceeded deadline, or a truncated window. The plugin never reports `failed`.
- A failed poll doubles the backoff, up to 3600 seconds. A rate limit error waits for the longer of the backoff and the `Retry-After` delay.
- Health describes the polling listener only. The Actions stay independent of it.

## Action output

| Action | Method | Notes |
| :--- | :--- | :--- |
| `gitlab.get_issue` | GET | The issue document |
| `gitlab.create_issue_note` | POST | Writes a note on the issue |
| `gitlab.get_discussion` | GET | The discussion with its notes |
| `gitlab.reply_discussion` | POST | Writes a note inside the discussion |
| `gitlab.add_discussion_reaction` | GET then POST | Reacts to the first note of the discussion |

- Parameters are validated against the manifest schema before the call. `projectId` and `issueIid` are positive integers.
- The whole Action shares a 4 second deadline. Each request is additionally bounded by the client timeout.
- The serialized output is capped at 256 KiB. Exceeding the cap after the write already happened is reported as an uncertain outcome, so the host records the step as unknown and does not retry it.
- A transport failure, a truncated response, or a 5xx response during a write is likewise uncertain. A rejected write and every read failure are definitive failures.
- Artifacts are always empty. GitLab documents are returned as raw JSON.

## Test focus

`src/tests.rs` drives a scripted local HTTP server and pins the behaviour that matters:

- Request paths, methods, the `PRIVATE-TOKEN` header, pagination continuation, and the first-note reaction rule.
- Baseline, incremental window, and page-limit truncation.
- Redirect refusal, `Retry-After` handling, and the response size limit.
- Uncertain versus definitive error classification for writes and reads.
- A failed identity call that keeps the instance unstarted, and the refusal of Actions after a stop.
