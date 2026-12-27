import { cleanup, resource } from "nsh";
import { getProxySettings, type ProxySettings } from "../api/proxy";
import { serverUrl } from "./connection";

const pendingWrites = new Map<string, Promise<ProxySettings>>();

type ProxyRead = { base: string; snapshot: ProxySettings | null; unconfirmed?: true };
type ProxyWrite = { kind: "saved" } | { kind: "failed"; error: unknown };

export function createProxySettings() {
  let confirmation: AbortController | undefined;
  const settings = resource(serverUrl, async (base, { signal }): Promise<ProxyRead> => {
    confirmation?.abort();
    // A write can finish after navigation. Don't load an older snapshot on the next page.
    await pendingWrites.get(base)?.catch(() => {});
    return { base, snapshot: await getProxySettings(base, signal) };
  });
  cleanup(() => confirmation?.abort());

  const current = () => {
    const data = settings();
    return settings.state() === "ready" && data?.base === serverUrl() ? data.snapshot : undefined;
  };

  const loadError = () => {
    const data = settings();
    const state = settings.state();
    if ((state === "ready" || state === "errored") && data?.base === serverUrl() && data.unconfirmed) {
      return "Could not confirm the proxy save. Retry to check the saved settings.";
    }
    if (state !== "errored") return null;
    return "Could not load proxy settings. Check the relayd connection and try again.";
  };

  const save = async (write: (base: string) => Promise<ProxySettings>): Promise<ProxyWrite | undefined> => {
    const base = serverUrl();
    if (!current() || pendingWrites.has(base)) return;
    const check = new AbortController();
    confirmation = check;
    const active = () => !check.signal.aborted && serverUrl() === base;
    const request = write(base);
    pendingWrites.set(base, request);
    try {
      const snapshot = await request;
      if (!active()) return;
      settings.mutate({ base, snapshot });
      return { kind: "saved" };
    } catch (error) {
      if (!active()) return;
      // A failed response does not prove that relayd rejected the write.
      settings.mutate({ base, snapshot: null });
      try {
        const snapshot = await getProxySettings(base, check.signal);
        if (active()) settings.mutate({ base, snapshot });
      } catch {
        if (active()) settings.mutate({ base, snapshot: null, unconfirmed: true });
      }
      if (active()) return { kind: "failed", error };
    } finally {
      if (confirmation === check) confirmation = undefined;
      pendingWrites.delete(base);
    }
  };

  return { current, loadError, retry: settings.refetch, save };
}
