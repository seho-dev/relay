import { isCanonicalVariable, jinjaStringToken, quoteJinjaString, variableToken, type VariableField, type VariableType } from "./variables";

const operators = ["==", "!=", "contains", ">", ">=", "<", "<="] as const;
export type ConditionOperator = (typeof operators)[number];
export type LiteralType = "string" | "number" | "boolean";
export type ConditionOperand =
  | { kind: "literal"; type: LiteralType; value: string | null }
  | { kind: "variable"; path: string };

export interface ConditionRule {
  id: number;
  left: string;
  operator: ConditionOperator;
  right: ConditionOperand;
}

export interface ConditionRules {
  kind: "rules";
  match: "all" | "any";
  rows: ConditionRule[];
}

export type ConditionDraft = ConditionRules | { kind: "custom"; expression: string } | null;

export function newConditionRule(id: number): ConditionRule {
  return { id, left: "", operator: "==", right: { kind: "literal", type: "string", value: null } };
}

const numberToken = String.raw`-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?`;
const numeric = new RegExp(`^${numberToken}$`);
const variable = new RegExp(`^${variableToken}$`);
const operandToken = `(?:${variableToken}|${jinjaStringToken}|${numberToken}|true|false)`;
// One parenthesized comparison at a time; an AND/OR inside a quoted value is not a separator.
const rowToken = String.raw`\((?:(?<left>${variableToken}) (?<operator>==|!=|>=|<=|>|<) (?<right>${operandToken})|(?<needle>${operandToken}) in (?<container>${variableToken}))\)`;

export function conditionOperators(field?: VariableField): readonly ConditionOperator[] {
  if (!field) return [];
  switch (field.type) {
    case "integer": case "number": return ["==", "!=", ">", ">=", "<", "<="];
    case "string": return ["==", "!=", "contains"];
    case "array": return ["==", "!=", "contains"];
    default: return ["==", "!="];
  }
}

export function conditionValueType(field: VariableField, operator: ConditionOperator): VariableType {
  return operator === "contains" && field.type === "array" ? field.itemType : field.type;
}

export function conditionLiteralType(type: VariableType): LiteralType | null {
  if (type === "integer") return "number";
  return type === "string" || type === "number" || type === "boolean" ? type : null;
}

export function canCompareVariable(left: VariableType, right: VariableType): boolean {
  return left === right || left === "unknown" || right === "unknown" ||
    (conditionLiteralType(left) === "number" && conditionLiteralType(right) === "number");
}

function operandExpression(operand: ConditionOperand): string | null {
  if (operand.kind === "variable") return isCanonicalVariable(operand.path) ? operand.path : null;
  if (operand.value === null) return null;
  if (operand.type === "boolean") return operand.value === "true" || operand.value === "false" ? operand.value : null;
  if (operand.type === "number") {
    const value = operand.value.trim();
    const number = Number(value);
    if (!numeric.test(value) || !Number.isFinite(number)) return null;
    return /^-?\d+$/.test(value) && !Number.isSafeInteger(number) ? null : value;
  }
  // MiniJinja cannot decode isolated UTF-16 surrogates.
  const quoted = quoteJinjaString(operand.value);
  try { encodeURIComponent(operand.value); } catch { return null; }
  return quoted;
}

export function serializeCondition(draft: ConditionDraft): string | null {
  if (!draft) return null;
  if (draft.kind === "custom") return draft.expression;
  const expressions: string[] = [];
  for (const row of draft.rows) {
    const right = operandExpression(row.right);
    if (!isCanonicalVariable(row.left) || right === null || !operators.includes(row.operator)) return null;
    expressions.push(row.operator === "contains" ? `(${right} in ${row.left})` : `(${row.left} ${row.operator} ${right})`);
  }
  return expressions.length ? expressions.join(draft.match === "all" ? " and " : " or ") : null;
}

export function parseCondition(expression?: string | null): ConditionDraft {
  if (expression === undefined || expression === null) return null;
  const custom: ConditionDraft = { kind: "custom", expression };
  const pattern = new RegExp(rowToken, "y");
  const rows: ConditionRule[] = [];
  let join: " and " | " or " | undefined;
  let offset = 0;
  while (offset < expression.length) {
    pattern.lastIndex = offset;
    const match = pattern.exec(expression)?.groups;
    if (!match) return custom;
    const value = match.right ?? match.needle;
    const right: ConditionOperand = variable.test(value) ? { kind: "variable", path: value }
      : value.startsWith('"') ? { kind: "literal", type: "string", value: JSON.parse(value) }
      : { kind: "literal", type: value === "true" || value === "false" ? "boolean" : "number", value };
    rows.push({ id: rows.length, left: match.left ?? match.container, operator: (match.operator ?? "contains") as ConditionOperator, right });
    offset = pattern.lastIndex;
    if (offset === expression.length) break;
    const next = expression.startsWith(" and ", offset) ? " and " : expression.startsWith(" or ", offset) ? " or " : undefined;
    if (!next || (join && next !== join) || offset + next.length === expression.length) return custom;
    join = next;
    offset += next.length;
  }
  const draft: ConditionRules = { kind: "rules", match: join === " or " ? "any" : "all", rows };
  return serializeCondition(draft) === expression ? draft : custom;
}

export function validateCondition(draft: ConditionDraft, fields: readonly VariableField[]): string | null {
  if (draft?.kind !== "rules") return null;
  if (!draft.rows.length) return "Add a rule or remove the condition.";
  for (const [index, row] of draft.rows.entries()) {
    const fail = (message: string) => `Rule ${index + 1}: ${message}`;
    const left = fields.find((field) => field.path === row.left);
    if (!left) return fail(row.left ? "This variable is no longer available. Choose another variable." : "Choose a variable.");
    if (!conditionOperators(left).includes(row.operator)) return fail("Choose an operator for this variable.");
    const type = conditionValueType(left, row.operator);
    if (row.right.kind === "variable") {
      const path = row.right.path;
      const right = fields.find((field) => field.path === path);
      if (!right) return fail(path ? "The comparison variable is no longer available." : "Choose a comparison variable.");
      if (!canCompareVariable(type, right.type)) return fail("Choose a comparison variable of the same type.");
    } else {
      const expected = conditionLiteralType(type);
      if (!expected || row.right.type !== expected || operandExpression(row.right) === null) {
        return fail(expected === "number" ? "Enter a valid number." : "Choose or enter a value.");
      }
      if (type === "integer" && !Number.isSafeInteger(Number(row.right.value))) return fail("Enter a whole number in the safe integer range.");
    }
  }
  return null;
}
