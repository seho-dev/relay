import { computed, signal, Text, View } from "nsh";
import {
  canCompareVariable,
  conditionLiteralType,
  conditionOperators,
  conditionValueType,
  newConditionRule,
  validateCondition,
  type ConditionDraft,
  type ConditionOperand,
  type ConditionOperator,
  type ConditionRule,
} from "../api/conditions";
import type { WhenFalse } from "../api/types";
import type { VariableField } from "../api/variables";
import { animateNextLayout, MOTION } from "../ui";
import { WorkflowButton, WorkflowInput, WorkflowSelect } from "../ui/WorkflowControls";
import { VariablePicker } from "./VariablePicker";

const policyItems = [
  { value: "skip", title: "Skip this step and continue" },
  { value: "stop", title: "End this run" },
];
const matchItems = [
  { value: "all", title: "All rules match (AND)" },
  { value: "any", title: "Any rule matches (OR)" },
];
const sourceItems = [{ value: "literal", title: "Literal value" }, { value: "variable", title: "Variable" }];
const boolItems = [{ value: "true", title: "True" }, { value: "false", title: "False" }];
const operatorLabels: Record<ConditionOperator, string> = {
  "==": "Equals", "!=": "Does not equal", contains: "Contains",
  ">": "Greater than", ">=": "At least", "<": "Less than", "<=": "At most",
};

function ConditionRuleRow(props: {
  rule: ConditionRule;
  index: number;
  fields: readonly VariableField[];
  initialFocus: boolean;
  onChange: (rule: ConditionRule) => void;
  onRemove: () => void;
}) {
  const name = () => `Rule ${props.index + 1}`;
  const left = computed(() => props.fields.find((field) => field.path === props.rule.left));
  const operators = computed(() => conditionOperators(left()));
  const valueType = () => left() ? conditionValueType(left()!, props.rule.operator) : "unknown";
  const literalType = () => conditionLiteralType(valueType());
  const rightFields = computed(() => props.fields.filter((field) => canCompareVariable(valueType(), field.type)));
  const rightValue = () => props.rule.right.kind === "literal" ? props.rule.right.value : null;
  const updateComparison = (field: VariableField, operator: ConditionOperator) => {
    const old = props.rule.right;
    const nextType = conditionLiteralType(conditionValueType(field, operator));
    const right: ConditionOperand = old.kind === "variable"
      ? old
      : nextType ? { kind: "literal", type: nextType, value: old.type === nextType ? old.value : null }
        : { kind: "variable", path: "" };
    animateNextLayout(MOTION.fast);
    props.onChange({ ...props.rule, left: field.path, operator, right });
  };

  return (
    <View class="gap-2 border-t border-border pt-2">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-xs font-medium text-foreground">{name()}</Text>
        <WorkflowButton icon="trash" iconOnly label={`Remove ${name().toLowerCase()}`} onPress={props.onRemove} />
      </View>
      <View class="flex-row gap-2">
        <View class="flex-1 min-w-0 gap-1">
          <Text class="text-xs text-muted-foreground">Variable</Text>
          <VariablePicker
            fields={props.fields} value={props.rule.left} label={`${name()} variable`} placeholder="Choose a variable"
            focusOnMount={props.initialFocus}
            onSelect={(path) => {
              const field = props.fields.find((choice) => choice.path === path);
              if (!field) return;
              const choices = conditionOperators(field);
              updateComparison(field, choices.includes(props.rule.operator) ? props.rule.operator : choices[0]);
            }}
          />
        </View>
        <View class="w-32 max-w-1/2 shrink-0 gap-1">
          <Text class="text-xs text-muted-foreground">Operator</Text>
          <WorkflowSelect
            items={operators().map((value) => ({ value, title: operatorLabels[value] }))}
            value={operators().includes(props.rule.operator) ? props.rule.operator : null}
            disabled={!left()} placeholder="Choose an operator" label={`${name()} operator`}
            onChange={(value) => {
              const field = left();
              if (field && value) updateComparison(field, value as ConditionOperator);
            }}
          />
        </View>
      </View>
      <If when={left()}>
        <View class="flex-row gap-2">
          <If when={literalType()}>
            <View class="w-32 max-w-1/2 shrink-0 gap-1">
              <Text class="text-xs text-muted-foreground">Compare with</Text>
              <WorkflowSelect
                items={sourceItems} value={props.rule.right.kind} label={`${name()} value source`}
                onChange={(value) => {
                  const type = literalType();
                  if (!type || !value || value === props.rule.right.kind) return;
                  animateNextLayout(MOTION.fast);
                  props.onChange({ ...props.rule, right: value === "variable" ? { kind: "variable", path: "" } : { kind: "literal", type, value: null } });
                }}
              />
            </View>
          </If>
          <View class="flex-1 min-w-0 gap-1">
            <Text class="text-xs text-muted-foreground">{props.rule.right.kind === "variable" || !literalType() ? "Comparison variable" : "Value"}</Text>
            <If when={props.rule.right.kind === "variable" || !literalType()} else={
              <If when={literalType() === "boolean"} else={
                <WorkflowInput
                  value={rightValue() ?? ""} keyboardType={literalType() === "number" ? "numbers-and-punctuation" : "default"}
                  accessibilityLabel={`${name()} value`} placeholder={literalType() === "number" ? "Enter a number" : "Enter text"}
                  onChange={({ value }) => {
                    const type = literalType();
                    if (type) props.onChange({ ...props.rule, right: { kind: "literal", type, value } });
                  }}
                />
              }>
                <WorkflowSelect items={boolItems} value={rightValue()} placeholder="Choose true or false" label={`${name()} value`}
                  onChange={(value) => props.onChange({ ...props.rule, right: { kind: "literal", type: "boolean", value } })}
                />
              </If>
            }>
              <VariablePicker
                fields={rightFields()} value={props.rule.right.kind === "variable" ? props.rule.right.path : undefined}
                label={`${name()} comparison variable`} placeholder="Choose a variable"
                onSelect={(path) => props.onChange({ ...props.rule, right: { kind: "variable", path } })}
              />
            </If>
          </View>
        </View>
      </If>
    </View>
  );
}

export function ConditionEditor(props: {
  draft: ConditionDraft;
  fields: readonly VariableField[];
  whenFalse: WhenFalse;
  showErrors: boolean;
  onChange: (draft: ConditionDraft) => void;
  onPolicyChange: (value: WhenFalse) => void;
}) {
  const addedRule = signal<number | null>(null);
  const rules = () => props.draft?.kind === "rules" ? props.draft : null;
  const error = computed(() => props.showErrors ? validateCondition(props.draft, props.fields) : null);
  const addRule = () => {
    const current = rules();
    const rows = current?.rows ?? [];
    const id = (rows[rows.length - 1]?.id ?? -1) + 1;
    animateNextLayout(MOTION.fast);
    addedRule.set(id);
    props.onChange({ kind: "rules", match: current?.match ?? "all", rows: [...rows, newConditionRule(id)] });
  };
  const removeCondition = () => {
    animateNextLayout(MOTION.fast);
    props.onChange(null);
  };
  return (
    <If when={props.draft !== null} else={
      <View class="self-start">
        <WorkflowButton icon="plus" label="Add condition" onPress={addRule} />
      </View>
    }>
      <View class="gap-2 border-t border-border pt-3">
        <Text class="text-xs font-semibold text-foreground">Condition</Text>
        <If when={props.draft?.kind === "custom"} else={
          <View class="gap-2">
            <If when={(rules()?.rows.length ?? 0) > 1}>
              <WorkflowSelect items={matchItems} value={rules()?.match ?? "all"} label="Match rules"
                onChange={(value) => {
                  const current = rules();
                  if (current && value) props.onChange({ ...current, match: value === "any" ? "any" : "all" });
                }}
              />
            </If>
            <Each of={rules()?.rows ?? []} key={(rule) => rule.id}>
              {(row, index) => (
                <ConditionRuleRow rule={row()} index={index()} fields={props.fields} initialFocus={row().id === addedRule()}
                  onChange={(next) => {
                    const current = rules();
                    if (current) props.onChange({ ...current, rows: current.rows.map((item) => item.id === next.id ? next : item) });
                  }}
                  onRemove={() => {
                    const current = rules();
                    if (!current) return;
                    const rows = current.rows.filter((item) => item.id !== row().id);
                    if (!rows.length) return removeCondition();
                    animateNextLayout(MOTION.fast);
                    props.onChange({ ...current, match: rows.length === 1 ? "all" : current.match, rows });
                  }}
                />
              )}
            </Each>
            <View class="self-start">
              <WorkflowButton icon="plus" label="Add rule" onPress={addRule} />
            </View>
            <If when={error()}><Text class="text-xs text-destructive">{error()}</Text></If>
          </View>
        }>
          <Text class="text-xs text-muted-foreground">Custom condition. Relay keeps it as written unless you replace or remove it.</Text>
          <View class="flex-row flex-wrap gap-2">
            <WorkflowButton outline label="Replace with rules" onPress={addRule} />
            <WorkflowButton label="Remove condition" onPress={removeCondition} />
          </View>
        </If>
        <View class="gap-1">
          <Text class="text-xs font-medium text-foreground">If the condition is false</Text>
          <WorkflowSelect items={policyItems} value={props.whenFalse} label="If the condition is false"
            onChange={(value) => props.onPolicyChange(value === "stop" ? "stop" : "skip")}
          />
        </View>
      </View>
    </If>
  );
}
