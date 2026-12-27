# Schemas, Composability, and Extensibility

Authoring rules that make every Action, QuickAction, and Trigger self-describing and freely composable inside Relay workflows. For the authoritative JSON Schema keyword subset and host/UI contract, read [wire-protocol.md#manifest](../../plugin-protocol/references/wire-protocol.md#manifest) and [wire-protocol.md#form-schemas](../../plugin-protocol/references/wire-protocol.md#form-schemas).

## Mandatory Schema Completeness

### Input `schema` (Every Action & QuickAction)

- Root must be `type: "object"` with `additionalProperties: false` (unless open key/value JSON is explicitly required), complete `properties`, and `required`.
- Every property must specify:
  - accurate JSON `type` matching the post-template resolved value expected by `execute`;
  - human-readable `title` (never leave the UI showing raw `camelCase` identifiers);
  - concise English `description` stating purpose, source, and common mix-ups (for example, project-local `issueIid` vs global `issueId`, or `postId` vs `rootId`);
  - real validation constraints (`minLength`, `maxLength`, `minimum`, `maximum`, `pattern`, `enum`, `format`);
  - supported widget annotations only (`x-widget`, `x-options-source`, `x-depends-on`, `default`).

### Output `outputSchema` (Every Trigger & Action)

- **MUST**: New plugins declare `outputSchema` on every Trigger and every Action (omit only if an Action genuinely returns an empty object and document why in `docs/integration.md`). Without `outputSchema`, the host variable picker exposes only an untyped `Whole event` / `Whole output`.
- Include a root `description` explaining trigger firing/exclusion conditions (for example, whether self-triggered events are ignored) or the Action return semantics.
- Every array node **MUST** declare `items` with its own `type` (and `properties` for objects).
- Include downstream wiring hints in `description` for locator IDs (for example, *"Use this as `issueIid` in GitLab actions."*).

### Good vs Bad Example

Bad (blocks variable picking, hides constraints, breaks composition):

```json
{
  "schema": {
    "type": "object",
    "properties": {
      "issue": { "type": "string" }
    }
  },
  "outputSchema": null
}
```

Good (typed, constrained, self-describing, composable):

```json
{
  "schema": {
    "type": "object",
    "additionalProperties": false,
    "properties": {
      "projectId": {
        "type": "integer",
        "title": "Project ID",
        "minimum": 1,
        "description": "Numeric ID of the project containing the issue."
      },
      "issueIid": {
        "type": "integer",
        "title": "Issue IID",
        "minimum": 1,
        "description": "Project-local issue number (for example 42 for #42), not the global issue ID."
      }
    },
    "required": ["projectId", "issueIid"]
  },
  "outputSchema": {
    "type": "object",
    "description": "Issue record returned by the service.",
    "properties": {
      "id": {
        "type": "integer",
        "title": "Issue ID",
        "description": "Global issue ID, distinct from the project-local issue IID."
      },
      "iid": {
        "type": "integer",
        "title": "Issue IID",
        "description": "Project-local issue number. Use this as issueIid in follow-up actions."
      },
      "title": {
        "type": "string",
        "title": "Issue title",
        "description": "Current title shown on the issue."
      },
      "labels": {
        "type": "array",
        "title": "Labels",
        "description": "Label names assigned to the issue.",
        "items": { "type": "string", "title": "Label" }
      }
    }
  }
}
```

## Type Accuracy for Host Composition

`outputSchema` directly controls Relay's `VariablePicker` and `ConditionEditor` behavior (details in [wire-protocol.md#composition-and-template-semantics](../../plugin-protocol/references/wire-protocol.md#composition-and-template-semantics)):

| Authoring Choice | Impact on Host Composition |
| :--- | :--- |
| Matching output `type` ↔ downstream param `type` | Downstream typed fields show the variable directly in `VariablePicker` (`integer` binds to `integer`/`number`; `string` to `string`). |
| Declaring `integer` / `number` | Unlocks range comparisons (`>`, `>=`, `<`, `<=`) in `ConditionEditor`. |
| Declaring `string` | Unlocks `contains` substring matching in `ConditionEditor`. |
| Declaring `array` with `items.type` | Unlocks typed membership checks (`contains`) in `ConditionEditor`; omitting `items.type` removes literal input typing. |
| Declaring nullable field with a fixed primitive `type` | Bad: misleads comparisons and type binding. Omit `type` and document nullability in `description`, or always emit a documented empty sentinel (such as `""`). |

## Strict Template Safety (Schema ↔ Runtime Parity)

- **Always emit declared keys**: Because the host evaluates MiniJinja in `UndefinedBehavior::Strict`, omitting a key declared in `outputSchema` fails downstream steps with `undefined template expression`. Emit `null` or a documented empty sentinel when a value is absent.
- **Clean identifier keys**: Prefer output property keys matching `^[A-Za-z_][A-Za-z0-9_]*$` and avoid MiniJinja keywords (`and`, `or`, `not`, `in`, `is`, `if`, `else`, `true`, `false`, `none`, `True`, `False`, `None`) so generated expressions use clean dot access (`trigger.issueIid`) instead of bracket quoting.
- **Test parity**: Assert in `src/tests.rs` that real `execute` outputs and emitted `TriggerEvent.payload` values satisfy every key and JSON type promised in `outputSchema`.

## Composable Primitive Design

- **Atomic actions**: Expose focused, reusable primitives (get, list, create, reply, react, dispatch) instead of hardcoding a multi-step business workflow inside a single Action.
- **Closed-loop outputs**: Ensure Triggers and read/list Actions emit all locator IDs needed by downstream Actions **plus** key content fields (title, message/body, author, URL, status) useful to other plugins (such as AI prompts or chat notifications).
- **Normalize deeply nested payloads**: When an upstream event nests identifiers deeply, surface canonical top-level keys alongside the structured sub-object (for example `postId`, `channelId`, `userId`, `rootId` plus nested `post.message`).
- **Structured JSON over formatted prose**: Return objects and arrays, never a pre-formatted text blob that forces downstream steps to parse strings.
- **Artifacts and QuickActions**: When an Action produces a reusable domain object for downstream steps or human follow-ups, emit a namespaced `ContextArtifact` (`<plugin_id>.<kind>`) and declare dependencies via `quickActions[].requires`.

## Dynamic Options, Conditionals, and Forward Compatibility

- **ID naming SSOT**: Keep `plugin.id` lowercase `[a-z0-9._-]` (1–128 chars, not `.`/`..`). Prefix every trigger, action, quick action, and artifact kind with `<plugin_id>.` in `snake_case` (for example `gitlab.get_issue`).
- **Dynamic choices**: Use `resolve_options` (`x-widget: select` + `x-options-source` + `x-depends-on` referencing non-secret sibling fields only) for remote or instance-dependent lists. Never require dynamic options to create the instance itself.
- **Conditional configs**: For mutually exclusive auth/connection modes, declare every field in parent `properties` (marking secrets `x-widget: secret` directly on the parent property) and express branches using the supported `oneOf` discriminator pattern.
- **Additive evolution**: Never rename published plugin/action/trigger IDs or change the type of an existing output field. Add new config or parameter fields as optional with Rust `#[serde(default = ...)]` (the host does not inject schema `default` values). Ignore unknown fields and event types from upstream APIs.
