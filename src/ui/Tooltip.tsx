import { context, split, Text, View } from "nsh";
import {
  Tooltip as ShadcnTooltip,
  type TooltipContentProps,
  type TooltipProps,
} from "nsh-shadcn";

type Side = NonNullable<TooltipProps["side"]>;
const TooltipSide = context<() => Side>(() => "top");
const arrow = {
  top: "left-1/2 -ml-[5px] -bottom-[3px] dark:border-r dark:border-b",
  bottom: "left-1/2 -ml-[5px] -top-[3px] dark:border-t dark:border-l",
  left: "top-1/2 -mt-[5px] -right-[3px] dark:border-t dark:border-r",
  right: "top-1/2 -mt-[5px] -left-[3px] dark:border-b dark:border-l",
};

export function Tooltip(props: TooltipProps) {
  return (
    <TooltipSide.Provider value={() => props.side ?? "top"}>
      <ShadcnTooltip {...props} />
    </TooltipSide.Provider>
  );
}

export function TooltipContent(props: TooltipContentProps) {
  // Shadcn's arrow hardcodes bg-foreground and has no styling hook.
  const [content, host] = split(props, ["class", "text", "children"]);
  const side = TooltipSide();
  return (
    <View
      {...host}
      class={`relative z-50 w-fit rounded-md bg-foreground px-3 py-1.5 text-xs text-balance text-background dark:border dark:border-border dark:bg-popover dark:text-popover-foreground dark:shadow-md ${content.class ?? ""}`}
    >
      <If when={content.text != null}>
        <Text>{content.text}</Text>
      </If>
      {content.children}
      <View
        class={`absolute z-50 size-2.5 rotate-45 rounded-[2px] bg-foreground dark:border-border dark:bg-popover ${arrow[side()]}`}
      />
    </View>
  );
}
