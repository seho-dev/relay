import { computed, effect, signal, Text, View } from "nsh";
import { resolveInstanceOptions } from "../api/instances";
import {
  extractDependsOnState,
  fieldLabel,
  isDynamicSelectProperty,
  isSecretProperty,
  isTemplateExpression,
  resolveConditionalBranch,
} from "../api/schema";
import type { JsonSchema, JsonSchemaProperty, SelectOption } from "../api/types";
import { serverUrl } from "../store/connection";
import {
  Button,
  Input,
  Spinner,
  Select,
  Switch,
  Textarea,
  type SelectItem,
} from "../ui";

function constraintHint(prop: JsonSchemaProperty, allowTemplates: boolean): string | null {
  const parts: string[] = [];
  if (prop.minimum !== undefined && prop.maximum !== undefined) {
    parts.push(`Range: ${prop.minimum}–${prop.maximum}`);
  } else if (prop.minimum !== undefined) {
    parts.push(`Min: ${prop.minimum}`);
  } else if (prop.maximum !== undefined) {
    parts.push(`Max: ${prop.maximum}`);
  }
  if (prop.minLength !== undefined && prop.minLength > 0 && prop.maxLength !== undefined) {
    parts.push(`Length: ${prop.minLength}–${prop.maxLength}`);
  } else if (prop.maxLength !== undefined) {
    parts.push(`Max ${prop.maxLength} chars`);
  }
  if (prop.pattern) {
    parts.push(`Pattern: ${prop.pattern}`);
  }
  if (prop.format) {
    parts.push(`Format: ${prop.format}`);
  }
  if (allowTemplates) {
    parts.push("Supports {{ template }}");
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

function encodeSelectValue(value: unknown): string {
  if (typeof value === "string") return `s:${value}`;
  return `j:${JSON.stringify(value)}`;
}

function decodeSelectValue(encoded: string): unknown {
  if (encoded.startsWith("s:")) return encoded.slice(2);
  if (encoded.startsWith("j:")) {
    try {
      return JSON.parse(encoded.slice(2));
    } catch {
      return encoded.slice(2);
    }
  }
  return encoded;
}

function FieldShell(props: {
  label: string;
  required: boolean;
  hint?: string | null;
  error?: string | null;
  headerRight?: any;
  children?: any;
}) {
  return (
    <View class="gap-1.5">
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-1 min-w-0">
          <Text class="text-xs font-medium text-foreground">
            {props.label}
          </Text>
          <If when={props.required}>
            <Text class="text-xs font-medium text-destructive">*</Text>
          </If>
        </View>
        <If when={props.headerRight}>{props.headerRight}</If>
      </View>
      {props.children}
      <If when={props.error}>
        <Text class="text-xs text-destructive">{props.error}</Text>
      </If>
      <If when={!props.error && props.hint}>
        <Text class="text-xs text-muted-foreground">{props.hint}</Text>
      </If>
    </View>
  );
}

function SecretField(props: {
  label: string;
  required: boolean;
  value: string;
  keptRedacted: boolean;
  error?: string | null;
  hint?: string | null;
  onChange: (value: string) => void;
}) {
  const revealed = signal(false);
  const placeholder = () =>
    props.keptRedacted ? "Saved — leave blank to keep" : "Enter secret";
  const helper = () => {
    if (props.keptRedacted && !props.value) {
      return "Encrypted on host. Leave blank to keep existing value, or type to replace.";
    }
    return props.hint ?? null;
  };
  return (
    <FieldShell
      label={props.label}
      required={props.required && !props.keptRedacted}
      error={props.error}
      hint={helper()}
      headerRight={
        <Button
          variant="ghost"
          size="xs"
          icon={revealed() ? "eye-off" : "eye"}
          label={revealed() ? "Hide" : "Show"}
          accessibilityLabel={
            revealed() ? `Hide ${props.label}` : `Show ${props.label}`
          }
          onPress={() => revealed.update((v) => !v)}
        />
      }
    >
      <Input
        type={revealed() ? "text" : "password"}
        value={props.value}
        placeholder={placeholder()}
        invalid={Boolean(props.error)}
        accessibilityLabel={props.label}
        onChange={({ value }) => props.onChange(value)}
      />
    </FieldShell>
  );
}

function DynamicSelectField(props: {
  fieldKey: string;
  prop: JsonSchemaProperty;
  schema: JsonSchema;
  values: Record<string, unknown>;
  value: unknown;
  required: boolean;
  allowTemplates: boolean;
  optionsInstanceId?: string;
  optionsInstanceRunning?: boolean;
  error?: string | null;
  onChange: (value: unknown) => void;
}) {
  const options = signal<SelectOption[]>([]);
  const loading = signal(false);
  const fetchError = signal<string | null>(null);
  const refreshTick = signal(0);
  const manualMode = signal(
    props.allowTemplates && isTemplateExpression(props.value),
  );

  const label = () => fieldLabel(props.fieldKey, props.prop);
  // Workflow drafts replace the step object on every edit, not the selected instance.
  const instanceId = computed(() => props.optionsInstanceId);
  const source = () => props.prop["x-options-source"] ?? "";
  const dependsKey = computed(() =>
    JSON.stringify(
      extractDependsOnState(props.schema, props.fieldKey, props.values),
    ),
  );

  const canQuery = computed(
    () =>
      Boolean(instanceId()) &&
      props.optionsInstanceRunning === true &&
      source().length > 0,
  );

  effect(() => {
    const enabled = canQuery();
    const instId = instanceId();
    const src = source();
    const depJson = dependsKey();
    void refreshTick();

    if (!enabled || !instId || !src) {
      options.set([]);
      fetchError.set(null);
      loading.set(false);
      return;
    }

    const formState = JSON.parse(depJson) as Record<string, unknown>;
    const controller = new AbortController();
    let cancelled = false;
    loading.set(true);
    fetchError.set(null);

    void resolveInstanceOptions(
      serverUrl(),
      instId,
      src,
      formState,
      controller.signal,
    )
      .then((result) => {
        if (cancelled) return;
        options.set(result);
        loading.set(false);
      })
      .catch((error) => {
        if (cancelled) return;
        fetchError.set(error instanceof Error ? error.message : String(error));
        loading.set(false);
      });

    return () => {
      cancelled = true;
      controller.abort();
    };
  });

  const selectItems = computed<SelectItem[]>(() =>
    options().map((opt) => ({
      value: encodeSelectValue(opt.value),
      title: opt.label,
    })),
  );

  const selectedEncoded = computed<string | null>(() => {
    const cur = props.value;
    if (cur === undefined || cur === null || cur === "") return null;
    return encodeSelectValue(cur);
  });

  const statusNote = () => {
    if (!instanceId()) {
      return "Save this instance and start it to load dynamic choices.";
    }
    if (!props.optionsInstanceRunning) {
      return "Start the selected instance to load dynamic choices.";
    }
    if (fetchError()) {
      return `Could not load options: ${fetchError()}`;
    }
    if (!loading() && options().length === 0) {
      return "No choices returned by the plugin.";
    }
    return null;
  };

  return (
    <FieldShell
      label={label()}
      required={props.required}
      error={props.error}
      hint={
        manualMode()
          ? "Enter a literal value or {{ template }} expression."
          : statusNote()
      }
      headerRight={
        <View class="flex-row items-center gap-1">
          <If when={loading()}>
            <Spinner accessibilityLabel={`Loading ${label()} options`} />
          </If>
          <If when={canQuery() && !manualMode()}>
            <Button
              variant="ghost"
              size="xs"
              icon="refresh-cw"
              accessibilityLabel={`Reload ${label()} options`}
              onPress={() => refreshTick.update((n) => n + 1)}
            />
          </If>
          <If when={props.value !== undefined && props.value !== null && props.value !== "" && !props.required}>
            <Button
              variant="ghost"
              size="xs"
              label="Clear"
              onPress={() => props.onChange("")}
            />
          </If>
          <If when={props.allowTemplates}>
            <Button
              variant="ghost"
              size="xs"
              icon="code"
              label={manualMode() ? "Select" : "Template"}
              onPress={() => manualMode.update((v) => !v)}
            />
          </If>
        </View>
      }
    >
      <If
        when={manualMode()}
        else={
          <Select
            items={selectItems()}
            value={selectedEncoded()}
            placeholder={
              loading()
                ? "Loading options..."
                : canQuery()
                  ? `Select ${label().toLowerCase()}`
                  : "Instance not running"
            }
            disabled={!canQuery() && selectItems().length === 0}
            invalid={Boolean(props.error)}
            accessibilityLabel={label()}
            onValueChange={({ value }) =>
              props.onChange(value ? decodeSelectValue(value) : "")
            }
          />
        }
      >
        <Input
          value={typeof props.value === "string" ? props.value : ""}
          placeholder={`Value or {{ trigger.${props.fieldKey} }}`}
          invalid={Boolean(props.error)}
          accessibilityLabel={label()}
          class="font-mono"
          onChange={({ value }) => props.onChange(value)}
        />
      </If>
    </FieldShell>
  );
}

function TypedField(props: {
  fieldKey: string;
  prop: JsonSchemaProperty;
  value: unknown;
  required: boolean;
  allowTemplates: boolean;
  error?: string | null;
  onChange: (value: unknown) => void;
}) {
  const templateMode = signal(
    props.allowTemplates && isTemplateExpression(props.value),
  );
  const label = () => fieldLabel(props.fieldKey, props.prop);
  const hint = () => constraintHint(props.prop, props.allowTemplates);

  const isEnum = () =>
    Array.isArray(props.prop.enum) && props.prop.enum.length > 0;
  const isBool = () => props.prop.type === "boolean";
  const isInt = () => props.prop.type === "integer";
  const isOpenObject = () =>
    props.prop.type === "object" && !props.prop.properties;
  const isLongText = () =>
    props.prop.type === "string" &&
    props.prop.maxLength !== undefined &&
    props.prop.maxLength > 1000;

  const enumItems = computed<SelectItem[]>(() =>
    (props.prop.enum ?? []).map((item) => ({
      value: encodeSelectValue(item),
      title: String(item),
    })),
  );

  const enumSelected = () => {
    const cur = props.value;
    if (cur === undefined || cur === null || cur === "") return null;
    return encodeSelectValue(cur);
  };

  if (isBool()) {
    return (
      <FieldShell
        label={label()}
        required={props.required}
        error={props.error}
        hint={hint()}
        headerRight={
          <If when={props.allowTemplates}>
            <Button
              variant="ghost"
              size="xs"
              icon="code"
              label={templateMode() ? "Switch" : "Template"}
              onPress={() => {
                const next = !templateMode();
                templateMode.set(next);
                props.onChange(next ? "" : false);
              }}
            />
          </If>
        }
      >
        <If
          when={templateMode()}
          else={
            <View class="flex-row items-center gap-2.5 py-0.5">
              <Switch
                checked={props.value === true}
                accessibilityLabel={label()}
                onCheckedChange={({ checked }) => props.onChange(checked)}
              />
              <Text class="text-xs text-muted-foreground">
                {props.value === true ? "Enabled" : "Disabled"}
              </Text>
            </View>
          }
        >
          <Input
            value={typeof props.value === "string" ? props.value : ""}
            placeholder="{{ trigger.flag }}"
            invalid={Boolean(props.error)}
            accessibilityLabel={label()}
            class="font-mono"
            onChange={({ value }) => props.onChange(value)}
          />
        </If>
      </FieldShell>
    );
  }

  if (isEnum()) {
    return (
      <FieldShell
        label={label()}
        required={props.required}
        error={props.error}
        hint={hint()}
        headerRight={
          <View class="flex-row items-center gap-1">
            <If when={!props.required && enumSelected() !== null && !templateMode()}>
              <Button
                variant="ghost"
                size="xs"
                label="Clear"
                onPress={() => props.onChange("")}
              />
            </If>
            <If when={props.allowTemplates}>
              <Button
                variant="ghost"
                size="xs"
                icon="code"
                label={templateMode() ? "Select" : "Template"}
                onPress={() => templateMode.update((v) => !v)}
              />
            </If>
          </View>
        }
      >
        <If
          when={templateMode()}
          else={
            <Select
              items={enumItems()}
              value={enumSelected()}
              placeholder={`Select ${label().toLowerCase()}`}
              invalid={Boolean(props.error)}
              accessibilityLabel={label()}
              onValueChange={({ value }) =>
                props.onChange(value ? decodeSelectValue(value) : "")
              }
            />
          }
        >
          <Input
            value={typeof props.value === "string" ? props.value : ""}
            placeholder={`{{ trigger.${props.fieldKey} }}`}
            invalid={Boolean(props.error)}
            accessibilityLabel={label()}
            class="font-mono"
            onChange={({ value }) => props.onChange(value)}
          />
        </If>
      </FieldShell>
    );
  }

  if (isOpenObject()) {
    return (
      <FieldShell
        label={label()}
        required={props.required}
        error={props.error}
        hint={
          props.allowTemplates
            ? "JSON object or {{ template }} expression"
            : "JSON object"
        }
      >
        <Textarea
          value={typeof props.value === "string" ? props.value : ""}
          placeholder={
            props.allowTemplates ? '{"key": "value"} or {{ trigger }}' : '{"key": "value"}'
          }
          invalid={Boolean(props.error)}
          accessibilityLabel={label()}
          class="font-mono"
          onChange={({ value }) => props.onChange(value)}
        />
      </FieldShell>
    );
  }

  if (isInt()) {
    return (
      <FieldShell
        label={label()}
        required={props.required}
        error={props.error}
        hint={hint()}
        headerRight={
          <If when={props.allowTemplates}>
            <Button
              variant="ghost"
              size="xs"
              icon="code"
              label={templateMode() ? "Number" : "Template"}
              onPress={() => templateMode.update((v) => !v)}
            />
          </If>
        }
      >
        <Input
          type={templateMode() ? "text" : "number"}
          value={
            props.value === undefined || props.value === null
              ? ""
              : String(props.value)
          }
          placeholder={
            templateMode()
              ? "{{ trigger.count }}"
              : props.prop.default !== undefined
                ? String(props.prop.default)
                : "Enter integer"
          }
          invalid={Boolean(props.error)}
          accessibilityLabel={label()}
          class={templateMode() ? "font-mono" : "tabular-nums"}
          onChange={({ value }) => props.onChange(value)}
        />
      </FieldShell>
    );
  }

  if (isLongText()) {
    return (
      <FieldShell
        label={label()}
        required={props.required}
        error={props.error}
        hint={hint()}
      >
        <Textarea
          value={typeof props.value === "string" ? props.value : ""}
          placeholder={
            props.allowTemplates
              ? `Enter ${label().toLowerCase()} (supports {{ ... }})`
              : `Enter ${label().toLowerCase()}`
          }
          invalid={Boolean(props.error)}
          accessibilityLabel={label()}
          onChange={({ value }) => props.onChange(value)}
        />
      </FieldShell>
    );
  }

  return (
    <FieldShell
      label={label()}
      required={props.required}
      error={props.error}
      hint={hint()}
    >
      <Input
        type={props.prop.format === "uri" ? "url" : "text"}
        value={typeof props.value === "string" ? props.value : ""}
        placeholder={
          props.prop.default !== undefined
            ? String(props.prop.default)
            : props.allowTemplates
              ? `Value or {{ trigger.${props.fieldKey} }}`
              : `Enter ${label().toLowerCase()}`
        }
        invalid={Boolean(props.error)}
        accessibilityLabel={label()}
        onChange={({ value }) => props.onChange(value)}
      />
    </FieldShell>
  );
}

export function SchemaForm(props: {
  schema: JsonSchema | undefined;
  values: Record<string, unknown>;
  errors: Record<string, string>;
  isEdit?: boolean;
  redactedSecrets?: ReadonlySet<string>;
  allowTemplates?: boolean;
  optionsInstanceId?: string;
  optionsInstanceRunning?: boolean;
  onChange: (nextValues: Record<string, unknown>) => void;
}) {
  const conditional = computed(() =>
    resolveConditionalBranch(props.schema, props.values),
  );

  const visibleKeys = computed(() => {
    const properties = props.schema?.properties ?? {};
    const forbidden = conditional().forbiddenKeys;
    return Object.keys(properties).filter((key) => !forbidden.has(key));
  });

  const updateField = (key: string, value: unknown) => {
    props.onChange({
      ...props.values,
      [key]: value,
    });
  };

  return (
    <If
      when={visibleKeys().length > 0}
      else={
        <Text class="text-xs text-muted-foreground">
          No configurable fields for this schema.
        </Text>
      }
    >
      <View class="gap-3.5">
        <Each of={visibleKeys()} key={(key) => key}>
          {(keyAccessor) => {
            const prop = () => props.schema?.properties?.[keyAccessor()] ?? {};
            const required = () => conditional().requiredKeys.has(keyAccessor());
            const error = () => props.errors[keyAccessor()] ?? null;
            const value = () => props.values[keyAccessor()];
            const keptRedacted = () =>
              Boolean(
                props.isEdit && props.redactedSecrets?.has(keyAccessor()),
              );

            return (
              <If
                when={isSecretProperty(prop())}
                else={
                  <If
                    when={isDynamicSelectProperty(prop())}
                    else={
                      <TypedField
                        fieldKey={keyAccessor()}
                        prop={prop()}
                        value={value()}
                        required={required()}
                        allowTemplates={props.allowTemplates === true}
                        error={error()}
                        onChange={(next) => updateField(keyAccessor(), next)}
                      />
                    }
                  >
                    <DynamicSelectField
                      fieldKey={keyAccessor()}
                      prop={prop()}
                      schema={props.schema ?? {}}
                      values={props.values}
                      value={value()}
                      required={required()}
                      allowTemplates={props.allowTemplates === true}
                      optionsInstanceId={props.optionsInstanceId}
                      optionsInstanceRunning={props.optionsInstanceRunning}
                      error={error()}
                      onChange={(next) => updateField(keyAccessor(), next)}
                    />
                  </If>
                }
              >
                <SecretField
                  label={fieldLabel(keyAccessor(), prop())}
                  required={required()}
                  value={typeof value() === "string" ? (value() as string) : ""}
                  keptRedacted={keptRedacted()}
                  error={error()}
                  hint={constraintHint(prop(), false)}
                  onChange={(next) => updateField(keyAccessor(), next)}
                />
              </If>
            );
          }}
        </Each>
      </View>
    </If>
  );
}
