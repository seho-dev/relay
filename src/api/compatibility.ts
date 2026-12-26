import appConfig from "../../relay.config.json";
import { RelayApiError, requestJson } from "./http";
import { listPlugins } from "./plugins";

export const RELAYD_VERSION_REQUIREMENT = appConfig.relaydVersion;

export async function checkRelaydCompatibility(
  base: string,
  signal: AbortSignal,
): Promise<{ version: string | null } | null> {
  let response: unknown;
  try {
    response = await requestJson(
      base,
      `/api/version?requirement=${encodeURIComponent(RELAYD_VERSION_REQUIREMENT)}`,
      { signal, cache: "no-store" },
    );
  } catch (error) {
    if (!(error instanceof RelayApiError) || error.status !== 404) throw error;
    signal.throwIfAborted();
    if (!Array.isArray(await listPlugins(base, signal))) {
      throw new Error("Invalid response from relayd /api/plugins.");
    }
    return { version: null };
  }

  if (
    !response ||
    typeof response !== "object" ||
    !("version" in response) ||
    typeof response.version !== "string" ||
    !response.version.trim() ||
    !("compatible" in response) ||
    typeof response.compatible !== "boolean"
  ) {
    throw new Error("Invalid response from relayd /api/version.");
  }
  return response.compatible ? null : { version: response.version };
}
