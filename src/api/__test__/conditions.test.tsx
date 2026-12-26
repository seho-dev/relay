import { expect, test } from "nsh/test";
import {
  newConditionRule,
  parseCondition,
  serializeCondition,
  validateCondition,
  type ConditionDraft,
  type ConditionOperand,
} from "../conditions";
import {
  canBindVariable,
  insertParameterVariable,
  listVariableFields,
  unavailableParameterReference,
  type VariableField,
} from "../variables";

const fields: VariableField[] = [
  { path: "trigger.text", label: "Text", group: "Trigger event", type: "string", itemType: "unknown" },
  { path: "trigger.count", label: "Count", group: "Trigger event", type: "integer", itemType: "unknown" },
  { path: "trigger.active", label: "Active", group: "Trigger event", type: "boolean", itemType: "unknown" },
  { path: "steps[\"step-1\"].output[\"a b\"]", label: "A b", group: "Step step-1", type: "string", itemType: "unknown" },
];

test("AND/OR rules round-trip with quoted literals, keywords, braces, and non-identifier keys", () => {
  const tricky = 'say "and" { {{value}} }';
  const rows = [
    { ...newConditionRule(1), left: "trigger.text", operator: "==" as const, right: { kind: "literal" as const, type: "string" as const, value: tricky } },
    { ...newConditionRule(2), left: "steps[\"step-1\"].output[\"a b\"]", operator: "==" as const, right: { kind: "variable" as const, path: "trigger.text" } },
  ];
  const all: ConditionDraft = { kind: "rules", match: "all", rows };
  const expression = serializeCondition(all)!;
  expect(expression).toBe(
    `(trigger.text == "say \\"and\\" \\u007b \\u007b\\u007bvalue\\u007d\\u007d \\u007d") and (steps["step-1"].output["a b"] == trigger.text)`,
  );
  expect(parseCondition(expression)).toEqual({
    kind: "rules",
    match: "all",
    rows: [{ ...rows[0], id: 0 }, { ...rows[1], id: 1 }],
  });

  const any: ConditionDraft = { kind: "rules", match: "any", rows: [rows[0], rows[1]] };
  const orExpression = serializeCondition(any)!;
  expect(orExpression).toContain(" or ");
  expect(parseCondition(orExpression)).toEqual({
    kind: "rules",
    match: "any",
    rows: [{ ...rows[0], id: 0 }, { ...rows[1], id: 1 }],
  });
  expect(validateCondition(all, fields)).toBeNull();
});

test("numeric and boolean literals stay native; empty or malformed rules do not serialize", () => {
  const draft: ConditionDraft = {
    kind: "rules",
    match: "all",
    rows: [
      { ...newConditionRule(1), left: "trigger.count", operator: ">=", right: { kind: "literal", type: "number", value: " 7 " } },
      { ...newConditionRule(2), left: "trigger.active", operator: "==", right: { kind: "literal", type: "boolean", value: "true" } },
    ],
  };
  const expression = serializeCondition(draft)!;
  expect(expression).toBe("(trigger.count >= 7) and (trigger.active == true)");
  expect(parseCondition(expression)).toEqual({
    kind: "rules",
    match: "all",
    rows: [
      { ...draft.rows[0], id: 0, right: { kind: "literal", type: "number", value: "7" } },
      { ...draft.rows[1], id: 1 },
    ],
  });
  expect(validateCondition(draft, fields)).toBeNull();

  expect(serializeCondition(null)).toBeNull();
  expect(serializeCondition({ kind: "rules", match: "all", rows: [] })).toBeNull();
  expect(serializeCondition({ ...draft, rows: [{ ...newConditionRule(3), left: "trigger.count", operator: "==", right: { kind: "literal", type: "number", value: "1e999" } }] })).toBeNull();
  expect(serializeCondition({ ...draft, rows: [{ ...newConditionRule(4), left: "trigger.text", operator: "==", right: { kind: "literal", type: "string", value: "\ud800" } }] })).toBeNull();
});

test("custom conditions are kept byte-for-byte", () => {
  const expression = 'not (trigger["text"] == "a" or trigger["text"] == "b") and trigger["count"] > 2';
  expect(parseCondition(expression)).toEqual({ kind: "custom", expression });
  expect(serializeCondition({ kind: "custom", expression })).toBe(expression);
  expect(validateCondition({ kind: "custom", expression }, fields)).toBeNull();
  expect(parseCondition(null)).toBeNull();
});

test("validation catches missing fields, bad operators, and literal/type mismatches", () => {
  const row = (left: string, operator: "==" | ">" | "contains" = "==", right: ConditionOperand = { kind: "literal", type: "string", value: "x" }) => ({
    ...newConditionRule(1),
    left,
    operator,
    right,
  });
  const rules = (rows: ReturnType<typeof row>[]): ConditionDraft => ({ kind: "rules", match: "all", rows });

  expect(validateCondition(rules([]), fields)).toContain("Add a rule");
  expect(validateCondition(rules([row("trigger.gone")]), fields)).toContain("no longer available");
  expect(validateCondition(rules([row("trigger.text", "==", { kind: "variable", path: "trigger.gone" })]), fields)).toContain("comparison variable is no longer available");
  expect(validateCondition(rules([row("trigger.count", "==", { kind: "variable", path: "trigger.text" })]), fields)).toContain("same type");
  expect(validateCondition(rules([row("trigger.text", ">")]), fields)).toContain("Choose an operator");
  expect(validateCondition(rules([row("trigger.count", "==", { kind: "literal", type: "number", value: "1.5" })]), fields)).toContain("whole number");
  expect(validateCondition(rules([row("trigger.count", "==", { kind: "literal", type: "string", value: "1" })]), fields)).toContain("valid number");
});

test("variable fields, compose vs direct binding, and unavailable parameter references", () => {
  const generated = listVariableFields(
    { outputSchema: { type: "object", properties: { text: { type: "string", title: "Text" } } } },
    [{ id: "step-1", outputSchema: { type: "object", properties: { "a b": { type: "string" } } } }],
  );
  expect(generated.map((field) => field.path)).toEqual([
    "trigger",
    "trigger.text",
    "steps[\"step-1\"].output",
    "steps[\"step-1\"].output[\"a b\"]",
  ]);
  expect(insertParameterVariable("Got ", "trigger.text", true)).toBe("Got {{ trigger.text }}");
  expect(insertParameterVariable("Got ", "trigger.text", false)).toBe("{{ trigger.text }}");
  expect(insertParameterVariable("Got ", "trigger.text", true, true)).toBe("Got {{ trigger.text | string }}");
  expect(canBindVariable(fields[1], "number")).toBe(true);
  expect(canBindVariable(fields[0], "number")).toBe(false);
  expect(unavailableParameterReference("Got {{ steps.later.output.value }}", generated)).toBe("steps.later.output.value");
  expect(unavailableParameterReference("Got {{ steps[\"step-1\"].output[\"a b\"] }}", generated)).toBeNull();
});
