import { computed } from "nsh";
import type { VariableField } from "../api/variables";
import { WorkflowSelect } from "../ui/WorkflowControls";

export function VariablePicker(props: {
  fields: readonly VariableField[];
  value?: string;
  label: string;
  placeholder: string;
  action?: boolean;
  focusOnMount?: boolean;
  onSelect: (path: string) => void;
}) {
  const items = computed(() => props.fields.map((field) => ({
    value: field.path, title: field.label, group: field.group, description: field.description,
  })));
  const selected = computed(() => props.fields.find((field) => field.path === props.value));
  const selectionLabel = () => {
    const field = selected();
    return field ? `${field.group} · ${field.label}` : props.value ? "Unavailable variable" : props.placeholder;
  };
  return (
    <WorkflowSelect
      items={items()}
      value={selected()?.path ?? null}
      label={props.label}
      displayValue={selectionLabel()}
      invalid={Boolean(props.value && !selected())}
      variant={props.action ? "ghost" : undefined}
      focusOnMount={props.focusOnMount}
      search={{ placeholder: "Search fields", label: "Search variables", empty: props.fields.length ? "No matching fields" : "No available fields of this type" }}
      onChange={props.onSelect}
    />
  );
}
