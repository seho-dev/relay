import { jsonInit, requestJson } from "./http";
import type { Instance, InstanceState, SelectOption } from "./types";

export function listInstances(base: string, signal?: AbortSignal) {
  return requestJson<Instance[]>(base, "/api/instances", { signal });
}

export function listInstanceStates(base: string, signal?: AbortSignal) {
  return requestJson<InstanceState[]>(base, "/api/instance-states", { signal });
}

export function createInstance(
  base: string,
  instance: Omit<Instance, "id"> & { id?: string },
) {
  return requestJson<Instance>(base, "/api/instances", jsonInit("POST", instance));
}

export function updateInstance(base: string, id: string, instance: Instance) {
  return requestJson<Instance>(
    base,
    `/api/instances/${encodeURIComponent(id)}`,
    jsonInit("PUT", instance),
  );
}

export function deleteInstance(base: string, id: string) {
  return requestJson<{ ok: boolean }>(
    base,
    `/api/instances/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
}

export function toggleInstance(base: string, id: string) {
  return requestJson<Instance>(
    base,
    `/api/instances/${encodeURIComponent(id)}/toggle`,
    { method: "POST" },
  );
}

export function resolveInstanceOptions(
  base: string,
  id: string,
  source: string,
  formState: Record<string, unknown>,
  signal?: AbortSignal,
) {
  return requestJson<SelectOption[]>(
    base,
    `/api/instances/${encodeURIComponent(id)}/options`,
    {
      ...jsonInit("POST", { source, formState }),
      signal,
    },
  );
}
