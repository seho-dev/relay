import { AlertDialog } from "nsh/base";

export async function confirmAction(options: {
  title: string;
  description?: string;
  confirmLabel: string;
  destructive?: boolean;
}): Promise<boolean> {
  const { action } = await AlertDialog.show({
    title: options.title,
    description: options.description,
    actions: [
      { id: "cancel", label: "Cancel", role: "cancel" },
      {
        id: "confirm",
        label: options.confirmLabel,
        role: options.destructive ? "destructive" : "default",
      },
    ],
  });
  return action === "confirm";
}
