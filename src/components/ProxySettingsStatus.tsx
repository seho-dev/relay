import { Text, View } from "nsh";
import { Button } from "../ui";

export function ProxySettingsStatus(props: { error: string | null; onRetry: () => void }) {
  return (
    <View class="flex-row items-center gap-3">
      <Text
        class={`min-w-0 flex-1 text-xs ${props.error ? "text-destructive" : "text-muted-foreground"}`}
        accessibilityLiveRegion="polite"
      >
        {props.error ?? "Loading proxy settings…"}
      </Text>
      <If when={props.error}>
        <Button
          variant="outline"
          size="xs"
          label="Retry"
          accessibilityLabel="Retry proxy settings"
          class="motion-reduce:transition-none"
          onPress={props.onRetry}
        />
      </If>
    </View>
  );
}
