import { Text, View } from "nsh";
import { Button } from "nsh-shadcn";
import { Icon } from "./Icon";
import { dismissToast, toasts } from "../store/toasts";

export function ToastRegion() {
  return (
    <If when={toasts().length > 0}>
      <View class="fixed right-4 bottom-4 z-50 w-80 gap-2">
        <Each of={toasts()} key={(t) => t.id}>
          {(toast) => {
            const borderClass = () =>
              toast().kind === "error"
                ? "border-destructive/40"
                : toast().kind === "success"
                  ? "border-success/40"
                  : "border-border";
            const iconName = () =>
              toast().kind === "error"
                ? "alert-circle"
                : toast().kind === "success"
                  ? "check-circle"
                  : "info";
            const iconColor = () =>
              toast().kind === "error"
                ? "destructive"
                : toast().kind === "success"
                  ? "success"
                  : "info";
            return (
              <View
                role="alert"
                class={`flex-row items-start gap-2.5 rounded-(--radius) border bg-popover p-3 shadow-lg ${borderClass()}`}
              >
                <View class="pt-0.5 shrink-0">
                  <Icon
                    name={iconName()}
                    size={15}
                    color={iconColor()}
                  />
                </View>
                <View class="flex-1 min-w-0 gap-0.5">
                  <Text class="text-xs font-medium text-popover-foreground">
                    {toast().title}
                  </Text>
                  <If when={toast().description}>
                    <Text class="text-xs text-muted-foreground">
                      {toast().description}
                    </Text>
                  </If>
                </View>
                <Button
                  variant="ghost"
                  size="iconXs"
                  icon="x"
                  accessibilityLabel="Dismiss notification"
                  onPress={() => dismissToast(toast().id)}
                />
              </View>
            );
          }}
        </Each>
      </View>
    </If>
  );
}
