import { Text, View, type JSX } from "nsh";

export function SectionCard(props: {
  title?: string;
  description?: string;
  headerRight?: JSX.Element;
  children?: JSX.Element;
}) {
  return (
    <View class="rounded-(--radius) border border-border bg-card overflow-hidden">
      <If when={props.title || props.headerRight}>
        <View class="flex-row items-center justify-between gap-3 border-b border-border px-4 py-3">
          <View class="gap-0.5 min-w-0 flex-1">
            <If when={props.title}>
              <Text class="text-sm font-semibold text-card-foreground">
                {props.title}
              </Text>
            </If>
            <If when={props.description}>
              <Text class="text-xs text-muted-foreground">
                {props.description}
              </Text>
            </If>
          </View>
          <If when={props.headerRight}>
            <View class="shrink-0 flex-row items-center gap-2">
              {props.headerRight}
            </View>
          </If>
        </View>
      </If>
      <View class="p-4 gap-3">{props.children}</View>
    </View>
  );
}
