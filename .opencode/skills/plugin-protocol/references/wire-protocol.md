# Wire Protocol v1

Published contract between `relayd` and a plugin child process. SDK-side runtime internals live in [wire-runtime.md](wire-runtime.md); host-side discovery and supervision live in [process-lifecycle.md](process-lifecycle.md); the plugin quickstart lives in the [SDK README](../../../../crates/relay-sdk/README.md).

## Framing

- UTF-8 JSON-RPC 2.0 objects, one newline-terminated JSON object per frame.
- A complete frame, including its newline, is at most 1 MiB (`MAX_FRAME_BYTES`).
- A truncated, malformed, oversized, or invalid-version frame received from the peer closes the connection. There is no resynchronization.
- A frame built locally that exceeds the limit is rejected before it reaches a queue.
- Stdout carries protocol frames only. Diagnostics go to stderr.
- Request IDs are numeric `u64`, so responses may arrive out of order.

## Envelope

| Field | Rule |
| :--- | :--- |
| `jsonrpc` | Always `"2.0"` |
| `id` | Present on requests and responses, absent on notifications |
| `method` | Requests and notifications only |
| `params` | Requests and notifications only |
| `result` / `error` | Responses only, exactly one of the two |

An error object carries an integer `code` and a string `message`.

## Manifest

The `handshake` result is the plugin manifest:

| Field | Meaning |
| :--- | :--- |
| `id` | Plugin id. It must equal the descriptor `id`. |
| `protocolVersion` | Always `1` for this protocol version. |
| `hostVersion` | `semver` range of hosts the plugin supports. It must equal the descriptor `hostVersion` string. |
| `type` | Optional descriptive plugin-level classification: JSON string `"ai"` or `null`. Omission is accepted as `null` for legacy responses and offline cache; the AI plugin advertises `"ai"`. Metadata only: not a `plugin.json` field or compatibility check; `GET /api/plugins` returns the same value with no behavior or UI change. |
| `name` | Display name. |
| `configSchema` | JSON Schema of the instance configuration. A field marked `x-widget: secret` is encrypted by the host at rest. |
| `triggers` | `{id, name, outputSchema?}` list; `outputSchema` describes the trigger payload. |
| `actions` | `{id, name, schema, outputSchema?}` list; `schema` validates the Action parameters, `outputSchema` describes the Action output. |
| `quickActions` | `{id, name, schema, requires}` list; `requires` names the artifact types the Action needs. |

### Output schemas

`triggers[].outputSchema` and `actions[].outputSchema` are optional descriptive schemas of the actual trigger payload and Action `output` shape, for a generic variable picker. Use the JSON Schema subset relevant to data shape: `type`, `title`, `description`, `properties`, and `items`. The root matches the value the plugin actually emits: an object with `properties` for named keys, or an array with `items` for a list (for example `mattermost.list_team_channels` declares an array of channel objects); nested objects and arrays use `properties` and `items` as needed.

`description` is an optional plain-text JSON Schema string on any form or output schema node, including the root, nested properties, and array items. It provides help text distinct from the `title` label and does not affect submitted values, runtime payloads, or validation. Maintained plugins write descriptions in English; the host does not enforce a language. `GET /api/plugins` returns the annotation unchanged.

A plugin may declare only the keys it knows; undeclared keys are allowed. The host does not validate runtime trigger payloads or Action outputs against `outputSchema`, and it does not infer missing declarations. `actions[].schema` remains the input parameter schema validated when a step runs. Omitting `outputSchema` is valid for legacy manifests.

### Composition and template semantics

The host and UI consume `outputSchema` directly for workflow composition:

| Consumer | Behavior Driven by `outputSchema` |
| :--- | :--- |
| `VariablePicker` (`src/api/variables.ts`) | Recursively traverses `properties` under `trigger` and `steps.<id>.output`, using `title` as the display label (falling back to the property key) and `description` as help text. |
| Typed binding (`canBindVariable`) | Filters candidate variables for downstream typed parameters by `type` (`integer` is compatible with `number`; `unknown` matches any target). |
| `ConditionEditor` (`src/api/conditions.ts`) | `integer` / `number` unlock `==`, `!=`, `>`, `>=`, `<`, `<=`; `string` unlocks `==`, `!=`, `contains`; `array` unlocks `==`, `!=`, `contains` typed by `items.type`; other types allow `==`, `!=`. |
| Template resolution (`crates/relayd/src/template.rs`) | Evaluates expressions and conditions with MiniJinja `UndefinedBehavior::Strict`. A standalone `{{ expr }}` preserves native JSON types; interpolated strings render text. |

- Keys declared in `outputSchema` must exist at runtime. Emit `null` or a documented empty sentinel rather than omitting a declared key, or strict template evaluation fails with `undefined template expression`.
- Identifier keys matching `^[A-Za-z_][A-Za-z0-9_]*$` and excluding MiniJinja keywords (`and`, `or`, `not`, `in`, `is`, `if`, `else`, `true`, `false`, `none`, `True`, `False`, `None`) use dot access (for example `trigger.issueIid`). Other keys require quoted bracket access.

## Form schemas

`GET /api/plugins` returns the manifest schemas. Use the same JSON Schema subset below for all three kinds of plugin form. It defines what a generic renderer needs to support, not the full JSON Schema vocabulary.

| Schema | Values | Validated |
| :--- | :--- | :--- |
| `configSchema` | An instance `config` document. | On save. |
| `actions[].schema` | The `params` of a workflow step. | When the step runs, after template resolution. |
| `quickActions[].schema` | The `params` of a quick-action request. | On execution; the host checks artifact requirements separately. |

Host-owned fields such as the instance `name`, `enabled`, and `timeoutSeconds` or the step `instanceId`, `actionId`, and `executionMode` are outside the plugin schema. Render them as common controls. Trigger definitions have no form schema; select the instance and trigger ID.

Allow templates in workflow step parameters even when their string representation does not match the field type. The schema describes the resolved value: an expression can produce an integer or object, for example.

### Structure and controls

- The root is `type: "object"` with `properties`; `required` lists the keys that must be present.
- Prefer `additionalProperties: false` for fixed fields. If omitted, extra keys are allowed, as in Demo's configuration; they do not generate controls.
- `title` is the field label. Without it, the renderer falls back to the property key. A renderer can show optional [description](#output-schemas) help text when present and display the field normally when absent.
- `default` can prefill a new form. The host does not inject it, and it does not satisfy `required` unless the value is submitted.
- A `boolean` is a checkbox, an `integer` a number input, and a `string` a text input, or a select when it has `enum`.
- The supported `x-widget` overrides are `text` for a text input, `secret` for a masked input, and `select` for a static `enum` or a dynamic `x-options-source`.
- An `object` without `properties`, as in Demo's `demo.consume` parameter `item`, accepts a JSON object rather than fixed child fields.

Honor `minLength`, `maxLength`, `minimum`, `maximum`, and `pattern` for literal values. Treat `format` as a hint, not a guarantee of server-side validation; Mattermost checks its own URL rules.

### Dynamic options

An `x-widget: select` field with `x-options-source` takes its choices from the plugin's `options` method. Call `POST /api/instances/<id>/options` with the source string and form state, for example `{"source":"choices","formState":{"prefix":"X-"}}`.

- `x-depends-on` is an array of sibling field names, such as `["prefix"]` on Demo's `choice`. Send only the current non-secret dependency values in `formState`, or `{}` if there are no dependencies. Re-query when the selected instance or a dependency changes.
- Query an existing, enabled instance in the `running` state. Do not make a dynamic selection a prerequisite for creating the instance that serves it.
- Each result is a `SelectOption`: `{"label": "…", "value": …}` with a string `label` and any JSON `value`. The field stores the raw `value`, so it has to match the schema type of the field.

### Conditional fields

Mattermost uses the only supported `oneOf` pattern: each branch pins a discriminator property to a `const` and states its required and forbidden fields with `required` and `not`/`anyOf` of `required`.

```json
{
  "oneOf": [
    {
      "properties": { "authMode": { "const": "pat" } },
      "required": ["token"],
      "not": { "anyOf": [{ "required": ["loginId"] }, { "required": ["password"] }] }
    },
    {
      "properties": { "authMode": { "const": "password" } },
      "required": ["loginId", "password"],
      "not": { "required": ["token"] }
    }
  ]
}
```

Declare fields in the parent `properties`. For the matching branch, keep common fields, apply its `required` entries in addition to the parent's, and hide and omit forbidden fields from the submission. Hiding alone is not enough: the host validates the submitted values against the whole schema.

### Secrets

Declare `x-widget: secret` on the instance field itself, not only inside a conditional rule. The host encrypts marked instance fields at rest and returns them as `null` in the API. On edit, send `null` for an unchanged secret; send a new value to replace it. See [execution-state.md](../../../../crates/relayd/src/docs/execution-state.md#configuration-storage-and-secrets).

Do not put credentials in action or quick-action parameters: they are persisted in the run document without this secret handling.

### Examples

| Plugin | Demonstrated Subset |
| :--- | :--- |
| [AI](../../../../plugins/relay-plugin-ai/src/lib.rs) | Instance tool `enum`, dynamic model selector driven by `workspaceDir` |
| [Demo](../../../../plugins/relay-plugin-demo/src/lib.rs) | Open configuration object, `text`/`secret`/`select` widgets, `x-depends-on`, quick action |
| [GitLab](../../../../plugins/relay-plugin-gitlab/src/manifest.rs) | `default` annotations, number ranges, secret field |
| [Mattermost](../../../../plugins/relay-plugin-mattermost/src/manifest.rs) | `enum`, `format`, `pattern`, `oneOf` conditional |

When adding a form keyword or changing its meaning, update this contract (`.opencode/skills/plugin-protocol/references/wire-protocol.md`) and focused verification in the same change. Extend the shared rules rather than branching on plugin IDs in the renderer.

## Host methods

| Method | Parameters | Result |
| :--- | :--- | :--- |
| `handshake` | `{protocolVersion, hostVersion}` | `PluginManifest` |
| `start` | `{instanceId, config, timeoutSeconds?}` | `{}` |
| `stop` | `{instanceId}` | `{}` |
| `options` | `{instanceId, source, formState}` | `SelectOption[]` |
| `execute` | `{executionId, instanceId, instanceConfig, actionId, params, artifacts}` | `{output, artifacts}` |

- `handshake` is required before any other method. The compatibility fields of the returned manifest must match the descriptor exactly.
- `execute` carries the `executionId` that the host persists on the step or quick-action record. Use it to route log lines.
- `options` backs dynamic selectors as specified in [Form schemas](#form-schemas).
- `start` and `stop` are per instance; one child process serves every instance of one plugin.
- `timeoutSeconds` is the explicit deadline of that instance, an integer from 1 to 300, that bounds its `options` and `execute` calls. The host sends it in `start` only when the instance sets one, and omits it otherwise. The manifest carries no timeout field; calls without an explicit deadline use the 120 second default. A plugin built against an older SDK rejects a `start` payload that carries the field, so rebuild it before configuring a timeout.

## Plugin notifications

Notifications omit `id`.

| Method | Parameters |
| :--- | :--- |
| `trigger` | `{instanceId, triggerId, payload}` |
| `log` | `{executionId, message}` |
| `listener_health` | `{instanceId, listenerHealth}` |

- Trigger and listener-health notifications must name an instance of this plugin. A notification for a previously owned but stopped instance is ignored; a genuinely foreign instance ID stays a protocol violation.
- `listenerHealth` is `starting`, `healthy`, `degraded`, or `failed`. Build the host and reporting plugins together when using listener health.
- Plugin, instance, and listener-health events omit `runId`. Only real run events carry it.

## Error codes

| Code | Meaning |
| :--- | :--- |
| `-32000` | Handler failure |
| `-32001` | Incompatible host handshake |
| `-32002` | Action outcome uncertain |
| `-32601` | Unknown method |
| `-32602` | Malformed method parameters |

`-32002` is the only code that changes the recorded outcome: the host stores the action as `unknown` and never retries it. Every other code is a definitive `failed`.

## Descriptor format

Each plugin lives in its own immediate subdirectory of `RELAY_PLUGIN_DIR` and contains one `plugin.json`. The descriptor can be at the top of that subdirectory or nested inside it:

```json
{"id":"example","protocolVersion":1,"hostVersion":"^0.1","command":"./plugin","args":[]}
```

| Field | Rule |
| :--- | :--- |
| `id` | Required. 1–128 ASCII letters, digits, `-`, `_`, `.`, excluding `.` and `..`. |
| `protocolVersion` | Required. Must equal `1`. |
| `hostVersion` | Required. A `semver::VersionReq` checked against the running `relayd` version before the process is spawned. |
| `command` | Required, non-empty. A relative path resolves against the descriptor directory, not `PATH`. No shell expansion is performed. |
| `args` | Optional. Extra arguments passed to the command. |

- The child working directory is the descriptor directory.
- The descriptor carries no deadline. The deadline of a call is a property of the instance; see [execution-state.md](../../../../crates/relayd/src/docs/execution-state.md#configuration-storage-and-secrets).
- The child environment is cleared and repopulated from an allowlist: `PATH`, `HOME`, `USER`, `LOGNAME`, `TMPDIR`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TZ`, `SSL_CERT_FILE`, `SSL_CERT_DIR`. Host API tokens and arbitrary variables are not forwarded; plugin credentials belong in the instance configuration. Proxy environment variables are injected only when opted in via `<RELAY_DATA_DIR>/settings.json`; see [process-lifecycle.md](process-lifecycle.md#validation-order).
- The handshake manifest must match the descriptor `id`, `protocolVersion`, and `hostVersion` string exactly.
- Plugins run with the host user's privileges and are not sandboxed. Only point a descriptor at a trusted executable.

## Bounds

- Host calls default to a 120 second timeout. The `options` and `execute` calls of an instance use its `timeoutSeconds`, an integer from 1 to 300, when it is set. `handshake`, `start`, and `stop` always keep the 120 second default. A host `execute` timeout does not cancel work already running in the child.
- The host bounds the outgoing, pending, and trigger queues at 128 and the execution log queues at 64. The SDK bounds its writer and trigger queues and its concurrent handlers at 128.
- A queue overflow fails the affected call or terminates the offending process instead of allocating without bound. The host execution log queue is the exception: a full queue drops that log entry and reports it on stderr at most once per execution, a closed queue drops it silently, and the plugin keeps running.
- A start or stop timeout, an unconfirmed stop, EOF, child exit, write failure, or protocol failure fails every pending call. Actions are never replayed.
- The host never restarts a plugin process, and there is no URL installation, build, or update service. Packages use the descriptor directory format; see [process-lifecycle.md](process-lifecycle.md#package-installation-and-removal).
