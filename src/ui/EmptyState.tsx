import { Text, View, type JSX } from "nsh";
import { Icon, type IconName } from "./Icon";

export function EmptyState(props: {
  icon: IconName;
  title: string;
  description: string;
  actions?: JSX.Element;
}) {
  return (
    <View class="flex-1 items-center justify-center p-8">
      <View class="max-w-sm items-center gap-4">
        <View class="size-11 items-center justify-center rounded-xl border border-border bg-muted/60">
          <Icon name={props.icon} size={20} color="muted-foreground" />
        </View>
        <View class="items-center gap-1.5">
          <Text class="text-base font-semibold text-foreground text-center">
            {props.title}
          </Text>
          <Text class="text-sm text-muted-foreground text-center">
            {props.description}
          </Text>
        </View>
        <If when={props.actions}>
          <View class="flex-row flex-wrap items-center justify-center gap-2 pt-1">
            {props.actions}
          </View>
        </If>
      </View>
    </View>
  );
}
