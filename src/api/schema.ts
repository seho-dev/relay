import type {
  JsonSchema,
  JsonSchemaBranch,
  JsonSchemaNotRule,
  JsonSchemaProperty,
} from "./types";

export interface ConditionalResolution {
  activeBranch: JsonSchemaBranch | null;
  discriminatorKey: string | null;
  requiredKeys: Set<string>;
  forbiddenKeys: Set<string>;
}

export interface InitializedForm {
  values: Record<string, unknown>;
  redactedSecrets: Set<string>;
}

export interface FormBuildOptions {
  isEdit?: boolean;
  redactedSecrets?: ReadonlySet<string>;
  allowTemplates?: boolean;
}

export function isTemplateExpression(value: unknown): boolean {
  return (
    typeof value === "string" && value.includes("{{") && value.includes("}}")
  );
}

function collectNotRequired(rule: JsonSchemaNotRule | undefined, out: Set<string>) {
  if (!rule) return;
  if (Array.isArray(rule.required)) {
    for (const key of rule.required) {
      out.add(key);
    }
  }
  if (Array.isArray(rule.anyOf)) {
    for (const sub of rule.anyOf) {
      collectNotRequired(sub, out);
    }
  }
}

export function resolveConditionalBranch(
  schema: JsonSchema | undefined,
  values: Record<string, unknown>,
): ConditionalResolution {
  const requiredKeys = new Set<string>(schema?.required ?? []);
  const forbiddenKeys = new Set<string>();
  let discriminatorKey: string | null = null;
  let activeBranch: JsonSchemaBranch | null = null;

  const branches = schema?.oneOf;
  if (!branches || branches.length === 0) {
    return { activeBranch, discriminatorKey, requiredKeys, forbiddenKeys };
  }

  for (const branch of branches) {
    const props = branch.properties;
    if (!props) continue;
    const entries = Object.entries(props);
    if (entries.length === 0) continue;
    if (!discriminatorKey) {
      discriminatorKey = entries[0][0];
    }
    const matches = entries.every(([key, rule]) => {
      if (rule.const === undefined) return false;
      return values[key] === rule.const;
    });
    if (matches) {
      activeBranch = branch;
      for (const req of branch.required ?? []) {
        requiredKeys.add(req);
      }
      collectNotRequired(branch.not, forbiddenKeys);
      break;
    }
  }

  return { activeBranch, discriminatorKey, requiredKeys, forbiddenKeys };
}

export function isSecretProperty(prop: JsonSchemaProperty | undefined): boolean {
  return prop?.["x-widget"] === "secret";
}

export function isDynamicSelectProperty(
  prop: JsonSchemaProperty | undefined,
): boolean {
  return (
    prop?.["x-widget"] === "select" &&
    typeof prop["x-options-source"] === "string" &&
    prop["x-options-source"].length > 0
  );
}

export function fieldLabel(key: string, prop: JsonSchemaProperty): string {
  return prop.title && prop.title.trim().length > 0 ? prop.title : key;
}

export function initFormValues(
  schema: JsonSchema | undefined,
  initial?: Record<string, unknown> | null,
  isEdit = false,
): InitializedForm {
  const values: Record<string, unknown> = {};
  const redactedSecrets = new Set<string>();
  const properties = schema?.properties ?? {};

  for (const [key, prop] of Object.entries(properties)) {
    const hasInitial =
      initial !== undefined &&
      initial !== null &&
      Object.prototype.hasOwnProperty.call(initial, key);
    const raw = hasInitial ? initial[key] : undefined;

    if (isSecretProperty(prop)) {
      if (isEdit && hasInitial && raw === null) {
        redactedSecrets.add(key);
        values[key] = "";
      } else if (typeof raw === "string") {
        values[key] = raw;
      } else {
        values[key] = "";
      }
      continue;
    }

    if (hasInitial && raw !== undefined) {
      if (prop.type === "object" && !prop.properties) {
        values[key] =
          typeof raw === "string" ? raw : JSON.stringify(raw, null, 2);
      } else if (prop.type === "integer" && typeof raw === "number") {
        values[key] = String(raw);
      } else if (prop.type === "boolean" && typeof raw === "boolean") {
        values[key] = raw;
      } else {
        values[key] = raw;
      }
      continue;
    }

    if (!isEdit && prop.default !== undefined) {
      if (prop.type === "integer" && typeof prop.default === "number") {
        values[key] = String(prop.default);
      } else if (prop.type === "object" && !prop.properties) {
        values[key] = JSON.stringify(prop.default, null, 2);
      } else {
        values[key] = prop.default;
      }
      continue;
    }

    if (prop.type === "boolean") {
      values[key] = false;
    } else if (prop.type === "object" && !prop.properties) {
      values[key] = "";
    } else {
      values[key] = "";
    }
  }

  return { values, redactedSecrets };
}

export function extractDependsOnState(
  schema: JsonSchema | undefined,
  fieldKey: string,
  values: Record<string, unknown>,
): Record<string, unknown> {
  const properties = schema?.properties ?? {};
  const field = properties[fieldKey];
  const deps = field?.["x-depends-on"];
  if (!deps || deps.length === 0) return {};

  const formState: Record<string, unknown> = {};
  for (const depKey of deps) {
    const depProp = properties[depKey];
    if (!depProp || isSecretProperty(depProp)) continue;
    const val = values[depKey];
    if (val === undefined || val === null || val === "") continue;
    if (depProp.type === "integer" && typeof val === "string") {
      if (/^-?\d+$/.test(val.trim())) {
        formState[depKey] = Number.parseInt(val.trim(), 10);
      }
    } else {
      formState[depKey] = val;
    }
  }
  return formState;
}

function parseIntegerValue(raw: unknown): number | null {
  if (typeof raw === "number" && Number.isInteger(raw)) return raw;
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (/^-?\d+$/.test(trimmed)) {
      const parsed = Number.parseInt(trimmed, 10);
      if (Number.isSafeInteger(parsed)) return parsed;
    }
  }
  return null;
}

function parseNumberValue(raw: unknown): number | null {
  if (typeof raw === "number") return Number.isFinite(raw) ? raw : null;
  if (typeof raw !== "string" || !/^-?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/.test(raw.trim())) return null;
  const value = Number(raw);
  return Number.isFinite(value) ? value : null;
}

export function buildSubmissionPayload(
  schema: JsonSchema | undefined,
  rawValues: Record<string, unknown>,
  options: FormBuildOptions = {},
): Record<string, unknown> {
  const isEdit = options.isEdit === true;
  const allowTemplates = options.allowTemplates === true;
  const redactedSecrets = options.redactedSecrets ?? new Set<string>();
  const properties = schema?.properties ?? {};
  const conditional = resolveConditionalBranch(schema, rawValues);
  const out: Record<string, unknown> = {};

  for (const [key, prop] of Object.entries(properties)) {
    if (conditional.forbiddenKeys.has(key)) {
      continue;
    }
    const raw = rawValues[key];
    const isRequired = conditional.requiredKeys.has(key);

    if (isSecretProperty(prop)) {
      const str = typeof raw === "string" ? raw : "";
      if (str.length > 0) {
        out[key] = str;
      } else if (isEdit && redactedSecrets.has(key)) {
        out[key] = null;
      } else if (isRequired) {
        out[key] = "";
      }
      continue;
    }

    if (allowTemplates && isTemplateExpression(raw)) {
      out[key] = raw;
      continue;
    }

    if (prop.type === "boolean") {
      if (typeof raw === "boolean") {
        out[key] = raw;
      } else if (raw === "true") {
        out[key] = true;
      } else if (raw === "false") {
        out[key] = false;
      } else if (isRequired) {
        out[key] = false;
      }
      continue;
    }

    if (prop.type === "integer" || prop.type === "number") {
      if (raw === undefined || raw === null || raw === "") {
        continue;
      }
      const parsed = prop.type === "integer" ? parseIntegerValue(raw) : parseNumberValue(raw);
      if (parsed !== null) {
        out[key] = parsed;
      }
      continue;
    }

    if (prop.type === "object" && !prop.properties) {
      if (raw === undefined || raw === null || raw === "") {
        continue;
      }
      if (typeof raw === "object") {
        out[key] = raw;
        continue;
      }
      if (typeof raw === "string") {
        const trimmed = raw.trim();
        if (!trimmed) continue;
        try {
          out[key] = JSON.parse(trimmed);
        } catch {
          // Validation surfaces invalid JSON before submit.
        }
      }
      continue;
    }

    if (raw === undefined || raw === null) {
      continue;
    }

    if (typeof raw === "string") {
      if (raw.length === 0) {
        continue;
      }
      out[key] = raw;
      continue;
    }

    // Preserve typed enum / select values (numbers, booleans, etc.) verbatim.
    out[key] = raw;
  }

  return out;
}

export function validateFormValues(
  schema: JsonSchema | undefined,
  rawValues: Record<string, unknown>,
  options: FormBuildOptions = {},
): Record<string, string> {
  const isEdit = options.isEdit === true;
  const allowTemplates = options.allowTemplates === true;
  const redactedSecrets = options.redactedSecrets ?? new Set<string>();
  const properties = schema?.properties ?? {};
  const conditional = resolveConditionalBranch(schema, rawValues);
  const errors: Record<string, string> = {};

  for (const [key, prop] of Object.entries(properties)) {
    if (conditional.forbiddenKeys.has(key)) {
      continue;
    }
    const label = fieldLabel(key, prop);
    const raw = rawValues[key];
    const isRequired = conditional.requiredKeys.has(key);

    if (isSecretProperty(prop)) {
      const str = typeof raw === "string" ? raw : "";
      const keptSecret = isEdit && redactedSecrets.has(key) && str.length === 0;
      if (keptSecret) {
        continue;
      }
      if (isRequired && str.length === 0) {
        errors[key] = `${label} is required.`;
        continue;
      }
      if (
        str.length > 0 &&
        prop.minLength !== undefined &&
        str.length < prop.minLength
      ) {
        errors[key] = `${label} must be at least ${prop.minLength} character${prop.minLength === 1 ? "" : "s"}.`;
      } else if (
        str.length > 0 &&
        prop.maxLength !== undefined &&
        str.length > prop.maxLength
      ) {
        errors[key] = `${label} must be at most ${prop.maxLength} characters.`;
      }
      continue;
    }

    if (allowTemplates && isTemplateExpression(raw)) {
      continue;
    }

    if (prop.type === "boolean") {
      if (isRequired && typeof raw !== "boolean") {
        errors[key] = `${label} is required.`;
      }
      continue;
    }

    if (prop.type === "integer" || prop.type === "number") {
      const isEmpty =
        raw === undefined ||
        raw === null ||
        (typeof raw === "string" && raw.trim() === "");
      if (isEmpty) {
        if (isRequired) {
          errors[key] = `${label} is required.`;
        }
        continue;
      }
      const parsed = prop.type === "integer" ? parseIntegerValue(raw) : parseNumberValue(raw);
      if (parsed === null) {
        errors[key] = `${label} must be ${prop.type === "integer" ? "a whole number" : "a number"}.`;
        continue;
      }
      if (prop.minimum !== undefined && parsed < prop.minimum) {
        errors[key] = `${label} must be at least ${prop.minimum}.`;
      } else if (prop.maximum !== undefined && parsed > prop.maximum) {
        errors[key] = `${label} must be at most ${prop.maximum}.`;
      }
      continue;
    }

    if (prop.type === "object" && !prop.properties) {
      const isEmpty =
        raw === undefined ||
        raw === null ||
        (typeof raw === "string" && raw.trim() === "");
      if (isEmpty) {
        if (isRequired) {
          errors[key] = `${label} is required.`;
        }
        continue;
      }
      if (typeof raw === "object" && !Array.isArray(raw)) {
        continue;
      }
      if (typeof raw === "string") {
        try {
          const parsed = JSON.parse(raw);
          if (
            typeof parsed !== "object" ||
            parsed === null ||
            Array.isArray(parsed)
          ) {
            errors[key] = `${label} must be a JSON object.`;
          }
        } catch {
          errors[key] = `${label} must be valid JSON.`;
        }
      } else {
        errors[key] = `${label} must be a JSON object.`;
      }
      continue;
    }

    const isEmpty =
      raw === undefined ||
      raw === null ||
      (typeof raw === "string" && raw.length === 0);
    if (isEmpty) {
      if (isRequired) {
        errors[key] = `${label} is required.`;
      }
      continue;
    }

    if (typeof raw === "string") {
      if (prop.minLength !== undefined && raw.length < prop.minLength) {
        errors[key] = `${label} must be at least ${prop.minLength} character${prop.minLength === 1 ? "" : "s"}.`;
        continue;
      }
      if (prop.maxLength !== undefined && raw.length > prop.maxLength) {
        errors[key] = `${label} must be at most ${prop.maxLength} characters.`;
        continue;
      }
      if (prop.pattern) {
        try {
          const regex = new RegExp(prop.pattern);
          if (!regex.test(raw)) {
            errors[key] = `${label} does not match the required pattern.`;
          }
        } catch {
          // Ignore invalid schema regex.
        }
      }
    }
  }

  return errors;
}
