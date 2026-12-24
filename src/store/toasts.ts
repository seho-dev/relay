import { signal } from "nsh";

export interface ToastMessage {
  id: number;
  kind: "info" | "success" | "error";
  title: string;
  description?: string;
}

const _toasts = signal<ToastMessage[]>([]);
const toastTimers = new Map<number, number>();
let nextToastId = 1;

export const toasts = () => _toasts();

export function pushToast(
  kind: ToastMessage["kind"],
  title: string,
  description?: string,
) {
  const id = nextToastId++;
  _toasts.update((list) => [...list.slice(-3), { id, kind, title, description }]);
  const timer = setTimeout(() => {
    dismissToast(id);
  }, kind === "error" ? 6000 : 3200);
  toastTimers.set(id, timer);
}

export function dismissToast(id: number) {
  const timer = toastTimers.get(id);
  if (timer !== undefined) {
    clearTimeout(timer);
    toastTimers.delete(id);
  }
  _toasts.update((list) => list.filter((t) => t.id !== id));
}

export function cleanupToastTimers() {
  for (const timer of toastTimers.values()) {
    clearTimeout(timer);
  }
  toastTimers.clear();
}
