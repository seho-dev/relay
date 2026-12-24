import { computed, signal } from "nsh";
import type { Instance, InstanceState, ListenerHealth } from "../api/types";

const _instances = signal<Instance[]>([]);
const _instanceStates = signal<InstanceState[]>([]);

export const instances = () => _instances();
export const instanceStates = () => _instanceStates();

export const instanceMap = computed(() => {
  const map = new Map<string, Instance>();
  for (const instance of _instances()) {
    map.set(instance.id, instance);
  }
  return map;
});

export const instanceStateMap = computed(() => {
  const map = new Map<string, InstanceState>();
  for (const state of _instanceStates()) {
    map.set(state.instanceId, state);
  }
  return map;
});

export function replaceInstances(list: Instance[]) {
  _instances.set(list);
}

export function replaceInstanceStates(states: InstanceState[]) {
  _instanceStates.set(states);
}

export function applyInstanceEvent(instanceId: string, data: unknown) {
  const next = data as InstanceState;
  if (!next || typeof next.status !== "string") return;

  _instanceStates.update((list) => {
    const idx = list.findIndex((state) => state.instanceId === instanceId);
    const record: InstanceState = {
      instanceId,
      status: next.status,
      lastError: next.lastError ?? null,
      listenerHealth: next.listenerHealth ?? null,
    };
    if (idx === -1) return [...list, record];
    return list.map((item, i) => (i === idx ? record : item));
  });
}

export function applyListenerHealthEvent(instanceId: string, data: unknown) {
  const listenerHealth = (data as { listenerHealth?: ListenerHealth } | null)
    ?.listenerHealth;
  if (!listenerHealth) return;

  _instanceStates.update((list) =>
    list.map((item) =>
      item.instanceId === instanceId
        ? { ...item, listenerHealth }
        : item,
    ),
  );
}
