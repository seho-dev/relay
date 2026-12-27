import { jsonInit, requestJson } from "./http";

export type ProxySettings = {
  url: string | null;
  plugins: Record<string, boolean>;
};

async function requestProxySettings(base: string, init: RequestInit): Promise<ProxySettings> {
  const data = await requestJson<unknown>(base, "/api/settings", init);
  const proxy = typeof data === "object" && data !== null && "proxy" in data ? data.proxy : null;
  if (
    typeof proxy !== "object" || proxy === null ||
    !("url" in proxy) || (proxy.url !== null && typeof proxy.url !== "string") ||
    !("plugins" in proxy) || typeof proxy.plugins !== "object" ||
    proxy.plugins === null || Array.isArray(proxy.plugins) ||
    !Object.values(proxy.plugins).every((enabled) => typeof enabled === "boolean")
  ) {
    throw new Error("relayd returned invalid proxy settings.");
  }
  return proxy as ProxySettings;
}

export function getProxySettings(base: string, signal: AbortSignal) {
  return requestProxySettings(base, { signal });
}

export function setProxyAddress(base: string, url: string | null) {
  return requestProxySettings(base, jsonInit("PATCH", { proxy: { url } }));
}

export function setPluginProxy(base: string, id: string, useRelayProxy: boolean) {
  return requestProxySettings(base, jsonInit("PATCH", { proxy: { plugins: { [id]: useRelayProxy } } }));
}
