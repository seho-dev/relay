import {
  Button as ShadcnButton,
  DialogContent as ShadcnDialogContent,
  type ButtonProps,
  type DialogContentProps,
} from "nsh-shadcn";

export function Button(props: ButtonProps) {
  const foreground = () =>
    props.variant === "outline" || props.variant === "ghost"
      ? "dark:text-foreground dark:hover:text-accent-foreground"
      : "";
  return <ShadcnButton {...props} class={`${foreground()} ${props.class ?? ""}`} />;
}

export function DialogContent(props: DialogContentProps) {
  return <ShadcnDialogContent {...props} class={`dark:text-foreground ${props.class ?? ""}`} />;
}
