import { jsonInit, requestJson } from "./http";
import type { DaemonSettingsPatch } from "./types";

export function getDaemonConfig(base: string, signal: AbortSignal): Promise<unknown> {
  return requestJson(base, "/api/config", { signal });
}

export function patchDaemonConfig(base: string, patch: DaemonSettingsPatch): Promise<unknown> {
  return requestJson(base, "/api/config", jsonInit("PATCH", patch));
}
