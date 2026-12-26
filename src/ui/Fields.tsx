import {
  Input as ShadcnInput,
  Select as ShadcnSelect,
  Textarea as ShadcnTextarea,
  type InputProps,
  type SelectProps,
  type TextareaProps,
} from "nsh-shadcn";

export function Input(props: InputProps) {
  return <ShadcnInput {...props} class={`text-foreground ${props.class ?? ""}`} />;
}

export function Select(props: SelectProps) {
  return <ShadcnSelect {...props} class={`text-foreground ${props.class ?? ""}`} />;
}

export function Textarea(props: TextareaProps) {
  return <ShadcnTextarea {...props} class={`text-foreground ${props.class ?? ""}`} />;
}
