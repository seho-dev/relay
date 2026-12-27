import { platform, Text, View, type JSX } from "nsh";
import { titleBar } from "nsh/desktop";
import { Button } from "./Chrome";

export function PageHeader(props: {
  title: string;
  subtitle?: string;
  sidebarCollapsed?: boolean;
  onExpandSidebar?: () => void;
  actions?: JSX.Element;
}) {
  const leftInset = () => {
    if (!props.sidebarCollapsed) return 16;
    if (platform.os === "macos") {
      const bar = titleBar();
      return Math.max(bar.left || 76, 76) + 8;
    }
    return 16;
  };

  return (
    <View
      desktop={{ windowDrag: true }}
      class="h-11 shrink-0 flex-row items-center justify-between gap-3 border-b border-border bg-background pr-4"
      style={{ paddingLeft: leftInset() }}
    >
      <View
        class="flex-row items-center gap-2 min-w-0 flex-1"
        desktop={{ windowDrag: true }}
      >
        <If when={props.sidebarCollapsed && props.onExpandSidebar}>
          <View desktop={{ windowDrag: false }}>
            <Button
              variant="ghost"
              size="iconSm"
              icon="panel-left"
              accessibilityLabel="Show sidebar"
              onPress={() => props.onExpandSidebar?.()}
            />
          </View>
        </If>
        <Text
          role="header"
          style={{ numberOfLines: 1 }}
          class="text-sm font-semibold text-foreground"
        >
          {props.title}
        </Text>
        <If when={props.subtitle}>
          <Text
            style={{ numberOfLines: 1 }}
            class="text-xs text-muted-foreground min-w-0"
          >
            {props.subtitle}
          </Text>
        </If>
      </View>
      <If when={props.actions}>
        <View
          desktop={{ windowDrag: false }}
          class="flex-row items-center gap-2 shrink-0"
        >
          {props.actions}
        </View>
      </If>
    </View>
  );
}
