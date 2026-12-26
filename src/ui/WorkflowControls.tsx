import { computed, effect, signal, Text, View, type ViewRef } from "nsh";
import { Button, Input, Select, type InputProps, type SelectEntry, type SelectItem } from "nsh/base";
import { Icon, type IconName } from "./Icon";

const feedback = "transition-colors duration-180 motion-reduce:transition-none focus-visible:ring-2 focus-visible:ring-ring";

export function WorkflowSelect(props: {
  label: string;
  items: (SelectItem & { description?: string })[];
  value: string | null;
  placeholder?: string;
  displayValue?: string;
  search?: { placeholder: string; label: string; empty: string };
  variant?: "ghost";
  disabled?: boolean;
  invalid?: boolean;
  focusOnMount?: boolean;
  onChange: (value: string) => void;
}) {
  const selected = computed(() => props.items.find((item) => item.value === props.value));
  const hasDescriptions = computed(() => props.items.some((item) => item.description?.trim()));
  const renderItem = (item: SelectEntry) => {
    const description = () => props.items[item.index]?.description?.trim();
    return (
      <View class="min-w-0 gap-0.5">
        <Text class="text-xs text-popover-foreground">{item.title}</Text>
        <If when={description()}>
          <Text class="text-xs text-muted-foreground">{description()}</Text>
        </If>
      </View>
    );
  };
  const trigger = signal<ViewRef | null>(null);
  let returnFocus = false;
  if (props.focusOnMount) effect(() => trigger()?.focus());
  return (
    <Select
      items={props.items}
      value={props.value}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      searchable={Boolean(props.search)}
      searchPlaceholder={props.search?.placeholder}
      searchAccessibilityLabel={props.search?.label}
      cover={false}
      offset={4}
      align={hasDescriptions() && props.variant === "ghost" ? "end" : undefined}
      popupClass={`rounded-(--radius) border border-border bg-popover p-1 shadow-md transition-opacity duration-180 motion-reduce:transition-none ${hasDescriptions() ? "min-w-64" : ""}`}
      popupStartingClass="opacity-0"
      popupEndingClass="opacity-0"
      itemClass="rounded-md px-2 py-1.5 text-xs text-popover-foreground focus:bg-muted selected:bg-accent disabled:opacity-50"
      renderItem={hasDescriptions() ? renderItem : undefined}
      groupClass="px-2 py-1.5 text-xs font-medium text-muted-foreground"
      searchClass="mx-1 mb-1 rounded-md border border-input px-2 py-1.5 text-xs text-foreground placeholder:text-muted-foreground"
      empty={<Text class="px-2 py-2 text-xs text-muted-foreground">{props.search?.empty ?? "No options"}</Text>}
      trigger={
        <View
          ref={(node) => trigger.set(node)}
          accessibilityState={{ invalid: props.invalid }}
          accessibilityHint={props.value ? props.displayValue : undefined}
          class={`flex-row items-center gap-1.5 min-w-0 rounded-md px-2 hover:bg-muted aria-expanded:bg-muted active:bg-accent disabled:opacity-50 ${feedback} ${props.variant === "ghost" ? "h-6" : "h-8 border border-input"}`}
        >
          <View class="flex-1 min-w-0 overflow-hidden">
            <Text class={`w-full text-xs ${props.invalid ? "text-destructive" : props.value || props.variant === "ghost" ? "text-foreground" : "text-muted-foreground"}`} style={{ numberOfLines: 1, textOverflow: "ellipsis" }}>
              {props.displayValue ?? selected()?.title ?? props.placeholder}
            </Text>
          </View>
          <Icon name="chevron-down" size={12} color="muted-foreground" class="shrink-0" />
        </View>
      }
      onChange={({ value }) => { if (value !== null) props.onChange(value); }}
      onOpenChange={({ open, reason }) => { returnFocus = !open && (reason === "cancel" || reason === "select"); }}
      onClose={() => { if (returnFocus) trigger()?.focus(); }}
    />
  );
}

export function WorkflowInput(props: Pick<InputProps, "value" | "keyboardType" | "placeholder" | "accessibilityLabel" | "onChange">) {
  return (
    <Input
      value={props.value} keyboardType={props.keyboardType} placeholder={props.placeholder}
      autoCapitalize="none" autoCorrect={false}
      accessibilityLabel={props.accessibilityLabel} onChange={props.onChange}
      class={`h-8 w-full min-w-0 rounded-md border border-input bg-background px-2 text-xs text-foreground placeholder:text-muted-foreground ${feedback}`}
    />
  );
}

export function WorkflowButton(props: {
  label: string;
  icon?: IconName;
  iconOnly?: boolean;
  outline?: boolean;
  onPress: () => void;
}) {
  return (
    <Button
      accessibilityLabel={props.label}
      onPress={props.onPress}
      class={`flex-row items-center justify-center gap-1.5 rounded-md hover:bg-muted active:bg-accent ${feedback} ${props.iconOnly ? "size-6" : "h-8 px-2"} ${props.outline ? "border border-input" : ""}`}
    >
      <If when={props.icon}>{(icon) => <Icon name={icon()} size={14} color="foreground" />}</If>
      <If when={!props.iconOnly}><Text class="text-xs font-medium text-foreground">{props.label}</Text></If>
    </Button>
  );
}
