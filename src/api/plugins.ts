import { requestJson } from "./http";
import type { PluginInstallation, PluginManifest, PluginState } from "./types";

export function listPlugins(base: string, signal?: AbortSignal) {
  return requestJson<PluginManifest[]>(base, "/api/plugins", { signal });
}

export function listPluginStates(base: string, signal?: AbortSignal) {
  return requestJson<PluginState[]>(base, "/api/plugin-states", { signal });
}

export function listPluginInstallations(base: string, signal?: AbortSignal) {
  return requestJson<PluginInstallation[]>(base, "/api/plugin-installations", {
    signal,
  });
}

export function uploadPlugin(
  base: string,
  bytes: Uint8Array,
): Promise<PluginInstallation> {
  return requestJson<PluginInstallation>(base, "/api/plugin-installations/upload", {
    method: "POST",
    headers: { "Content-Type": "application/gzip" },
    body: bytes,
  });
}

export function uninstallPlugin(base: string, id: string) {
  return requestJson<PluginInstallation>(
    base,
    `/api/plugin-installations/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
}
