import { Clipboard, signal, Text, View } from "nsh";
import { Button } from "./Chrome";

export function CodeBlock(props: {
  title?: string;
  content: string;
  compact?: boolean;
}) {
  const copied = signal(false);

  const copy = async () => {
    try {
      await Clipboard.writeText(props.content);
      copied.set(true);
      setTimeout(() => copied.set(false), 1500);
    } catch {
      // Clipboard may be unavailable in restricted contexts.
    }
  };

  return (
    <View class="rounded-(--radius) border border-border bg-muted/40 overflow-hidden">
      <View class="flex-row items-center justify-between gap-2 border-b border-border bg-muted/50 px-3 py-1.5">
        <Text class="text-xs font-medium text-muted-foreground">
          {props.title ?? "JSON"}
        </Text>
        <Button
          variant="ghost"
          size="xs"
          icon={copied() ? "check" : "copy"}
          label={copied() ? "Copied" : "Copy"}
          accessibilityLabel={`Copy ${props.title ?? "content"}`}
          onPress={copy}
        />
      </View>
      <View class={props.compact ? "p-2.5" : "p-3"}>
        <Text
          style={{ userSelect: "text" }}
          class="font-mono text-xs text-foreground"
        >
          {props.content}
        </Text>
      </View>
    </View>
  );
}
