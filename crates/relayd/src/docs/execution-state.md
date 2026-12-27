# Execution State

Scope: what the kernel persists about runs, how status is decided, and how interrupted work is treated.

## Storage

The database is `<RELAY_DATA_DIR>/relay.sqlite`. The default data directory is `relay-data`, relative to the host working directory.

Three SQLite tables, each holding one JSON document per row:

| Table | Key | Content |
| :--- | :--- | :--- |
| `plugin_instances` | instance id | plugin id, name, configuration, `enabled` intent |
| `workflows` | workflow id | trigger, linear steps, per-step `executionMode` |
| `runs` | run id | workflow snapshot, trigger payload, step and quick-action records, artifacts, logs, manual draft, `createdAt` (epoch ms); `GET /api/runs` returns runs newest-first |

A run document is rewritten as a whole on every transition, and every accepted log entry rewrites it again. There is no per-step table, and no plugin process state is persisted.

## Status values

| Scope | Values |
| :--- | :--- |
| Run | `running`, `waiting_approval`, `completed`, `filtered`, `failed`, `unknown`, `archived` |
| Step | `running`, `completed`, `skipped`, `failed`, `unknown` |
| Quick action | `running`, `completed`, `failed`, `unknown` |

`unknown` means the outcome is not known. `failed` means the outcome is definitively negative.

## Runtime state endpoints

`GET /api/plugin-states` returns one record per discovered plugin: `{pluginId, status, lastError}`. The status is `ready`, `stopped`, or `failed`. An explicit shutdown reports `stopped` without an error, not `failed`.

`GET /api/instance-states` returns one record per configured instance: `{instanceId, status, lastError}` plus an optional `listenerHealth` of `starting`, `healthy`, `degraded`, or `failed`. The instance status is `running`, `stopped`, or `failed`.

`lastError` is an in-memory diagnostic string or `null`, never persisted configuration.

Both records are runtime state and stay separate from the persisted `enabled` intent. Listener health is in-memory too: it does not decide whether an Action is available, and it is cleared on stop, replacement, or plugin exit. A disabled instance whose stop failed can report `failed` while it keeps `enabled: false`. A plugin reports listener health to the host over stdio, not over HTTP.

Lifecycle and listener-health WebSocket events carry no `runId`. Only run events do. Discovery finishes before the API starts, so no unobservable `starting` plugin status exists.

## Unknown versus failed

- A definitive negative result becomes `failed`: a handler error, a rejected parameter schema, a missing action, a disabled instance.
- A transport failure, a timeout, or a plugin that reports an uncertain outcome becomes `unknown`.
- The plugin signals an uncertain outcome with the `-32002` error code. The host maps it to `UnknownExecution` and never retries the action automatically.
- An action already queued to the child is not replayed on host restart.

## Recovery on reopen

`Kernel::open` rewrites every record that was still `running` when the previous host stopped:

- A `running` step becomes `unknown` with a "host interrupted after dispatch" error.
- A `running` quick action becomes `unknown`.
- A `running` run becomes `unknown`.

Nothing is re-dispatched, so reopening never resumes an in-flight action.

## Steps, conditions, and manual gates

- Steps run in order and `cursor` is the index of the next step.
- `when` is an optional MiniJinja expression string evaluated by the daemon with strict undefined behavior before parameter resolution or the approval pause. Absent or true proceeds; an evaluation error fails the run.
- When `when` evaluates false, the optional `whenFalse` field decides the outcome:
  - `skip` (default): record the step as `skipped` and continue with the next step. This is the behavior when `whenFalse` is omitted.
  - `stop`: record the current step as `skipped`, set the run status to `filtered`, and stop without executing remaining workflow steps. No failure is recorded and already completed steps are not undone; the historical run remains in `runs`.
- `whenFalse` has no effect when `when` is absent or evaluates true.
- Parameters are resolved with strict minijinja when the step is reached. A value that is exactly one `{{ ... }}` expression must evaluate to a defined value; undefined names are an error.
- A manual step pauses the run in `waiting_approval`. The evaluated configuration is persisted before the pause, so the approver sees what would run.
- `draft` replaces the resolved configuration of the current manual step and changes nothing else.
- `resume` accepts `step` or `all`. `all` sets `approve_all` for the rest of the run.
- The workflow definition is never modified by a run. A draft affects that run only.

## Rerun a failed or unknown step

`POST /api/runs/:id/rerun` accepts `{"stepId":"…"}` and returns the updated run. Only the current step with a recorded `failed` or `unknown` result matching the run status can be rerun. For an `unknown` result include `"acknowledgeUnknown":true` and `"expectedExecutionId":"…"` matching that result. The previous action may already have taken effect; a new attempt can duplicate its effects. A run marked `unknown` without a matching step result and execution ID cannot be rerun through this endpoint.

Rerun keeps the run ID, workflow snapshot, trigger, earlier step results, artifacts, logs, and quick-action history. It replaces the failure or unknown result and continues with the next step if it succeeds. Previously resolved parameters, including any manual draft, are reused. Manual steps require approval again, and a dispatched retry receives a new execution ID.

## Quick actions

- A quick action is appended to the run's `quick_actions` list with its own execution id and status.
- Its parameters are validated against the action schema from the manifest, and the action's `requires` list must be satisfied by artifacts already collected in the run.
- Artifacts returned by a quick action are appended to the run artifact bag.

## Logs

- Plugin log lines arrive as notifications keyed by execution id and are appended to the `logs` array of the run document, in the `runs` row of `<RELAY_DATA_DIR>/relay.sqlite`.
- A run keeps at most 1024 log entries and 256 KiB of log text. An entry that would exceed either limit is dropped before persistence and before the WebSocket event is published.
- The host queues log entries per execution in a queue of 64. A full queue drops that entry and writes at most one diagnostic to stderr for that execution. A closed queue drops the entry silently. The plugin keeps running and the dispatched action is unaffected.
- A missing or non-string execution id is a protocol error. Logs for untracked execution ids are ignored; a tracked execution must include a string message.
- A log persistence failure is printed to stderr and does not cancel the action that was already dispatched.
- Diagnostics stay on stderr. Relay does not persist them, so keeping them is the job of whoever starts the host.

## Artifacts

- An action returns an `output` document and optional artifacts. Artifacts accumulate in the run, are passed to later actions, and satisfy quick-action requirements.

## Configuration storage and secrets

- An instance configuration is stored as one JSON document in `plugin_instances`.
- An instance also carries the optional top-level `timeoutSeconds`, an integer from 1 to 300. It is a host field that every plugin instance has, and it bounds the `options` and `execute` calls of that instance, quick actions included. When it is omitted or null, those calls use the 120 second default. The host passes it to the plugin in the `start` payload, and omits it when it is unset. No manifest field declares it.
- Only fields whose schema marks them `x-widget: secret` are encrypted, with AES-256-GCM and a random nonce per value. The key lives in `<RELAY_DATA_DIR>/secret.key`, created with mode `0600`.
- Every other configuration field is stored as plain JSON.
- Reads that serve the API redact secret fields to null. The host decrypts only where it needs the plain configuration, for example when starting an instance, resolving options, checking a trigger, validating a workflow, or executing an action.
- Saving a configuration keeps the previous secret value when the new value is null.

## Operation admission

- Instance save, delete, and toggle, and run start, resume, rerun, and quick action run inside `operations::Operations::run`. Admission happens before the work starts, so a caller that disconnects does not cancel an admitted operation.
- `close()` stops new admissions with a "kernel is shutting down" error. `drain()` waits for the admitted operations to finish.
