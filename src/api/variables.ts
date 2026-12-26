import type { OutputSchema } from "./types";

export type VariableType = "string" | "boolean" | "integer" | "number" | "object" | "array" | "null" | "unknown";

export interface VariableField {
  path: string;
  label: string;
  group: string;
  description?: string;
  type: VariableType;
  itemType: VariableType;
}

const identifier = /^[A-Za-z_][A-Za-z0-9_]*$/;
const keywords = new Set(["and", "or", "not", "in", "is", "if", "else", "true", "false", "none", "True", "False", "None"]);

export function quoteJinjaString(value: string): string {
  // Quoted keys in parameter templates must not contain host delimiter pairs.
  return JSON.stringify(value).replace(/[{}]/g, (char) => char === "{" ? "\\u007b" : "\\u007d");
}

function keyAccess(key: string): string {
  return identifier.test(key) && !keywords.has(key) ? `.${key}` : `[${quoteJinjaString(key)}]`;
}

const stringToken = String.raw`"(?:[^"\\\x00-\x1f]|\\(?:["\\/bfnrt]|u[0-9a-fA-F]{4}))*"`;
const accessToken = String.raw`(?:\.[A-Za-z_][A-Za-z0-9_]*|\[${stringToken}\])`;
export const variableToken = String.raw`(?:trigger|steps${accessToken}\.output)${accessToken}*`;
export const jinjaStringToken = stringToken;
const access = new RegExp(String.raw`\.([A-Za-z_][A-Za-z0-9_]*)|\[(${stringToken})\]`, "g");
const reference = new RegExp(`^${variableToken}$`);

export function isCanonicalVariable(path: string): boolean {
  if (reference.exec(path)?.[0] !== path) return false;
  for (const [raw, dot, bracket] of path.matchAll(access)) {
    const key: string = dot ?? JSON.parse(bracket);
    try { encodeURIComponent(key); } catch { return false; }
    if (keyAccess(key) !== raw) return false;
  }
  return true;
}

function schemaType(schema: OutputSchema | null | undefined): VariableType {
  switch (schema?.type) {
    case "string": case "boolean": case "integer": case "number":
    case "object": case "array": case "null": return schema.type;
    default: return schema?.properties ? "object" : schema?.items ? "array" : "unknown";
  }
}

export function listVariableFields(
  trigger: { outputSchema?: OutputSchema | null } | null,
  priorSteps: ReadonlyArray<{ id: string; outputSchema?: OutputSchema | null }>,
): VariableField[] {
  const fields: VariableField[] = [];
  function add(path: string, group: string, label: string, schema?: OutputSchema | null, prefix = "") {
    const description = typeof schema?.description === "string" ? schema.description.trim() : "";
    fields.push({ path, group, label, type: schemaType(schema), itemType: schemaType(schema?.items), ...(description ? { description } : {}) });
    for (const [key, child] of Object.entries(schema?.properties ?? {})) {
      if (!child || typeof child !== "object") continue;
      const name = typeof child.title === "string" ? child.title.trim() || key : key;
      const childLabel = prefix ? `${prefix} / ${name}` : name;
      add(`${path}${keyAccess(key)}`, group, childLabel, child, childLabel);
    }
  }
  if (trigger) add("trigger", "Trigger event", "Whole event", trigger.outputSchema);
  for (const step of priorSteps) {
    const id = step.id.trim();
    if (id) add(`steps${keyAccess(id)}.output`, `Step ${id}`, "Whole output", step.outputSchema);
  }
  return fields;
}

export function templateReference(path: string): string {
  return `{{ ${path} }}`;
}

export function insertParameterVariable(current: unknown, path: string, compose: boolean, stringify = false): string {
  const template = templateReference(stringify ? `${path} | string` : path);
  return compose && typeof current === "string" ? `${current}${template}` : template;
}

export function canBindVariable(field: VariableField, target?: string): boolean {
  if (!target || field.type === "unknown") return true;
  return field.type === target || (target === "number" && field.type === "integer");
}

export function unavailableParameterReference(value: unknown, fields: readonly VariableField[]): string | null {
  if (typeof value !== "string") return null;
  const template = new RegExp(String.raw`{{\s*(${variableToken})(?: \| string)?\s*}}`, "g");
  const stepKey = new RegExp(String.raw`^steps(?:\.([A-Za-z_][A-Za-z0-9_]*)|\[(${stringToken})\])\.output`);
  for (const [, path] of value.matchAll(template)) {
    const key = stepKey.exec(path);
    if (!key) continue;
    const root = `steps${keyAccess(key[1] ?? JSON.parse(key[2]))}.output`;
    if (!fields.some((field) => field.path === root)) return path;
  }
  return null;
}
