import { cleanup, resource, signal, untracked } from "nsh";
import { getDaemonConfig, patchDaemonConfig } from "../api/config";
import type { DaemonSettings, DaemonSettingsPatch } from "../api/types";
import { captureSession, refreshVersion, serverUrl } from "./connection";

const pendingWrites = signal(new Map<string, Promise<SettingsWrite | undefined>>());

type SettingsRead = {
  base: string;
  snapshot: DaemonSettings | null;
  unconfirmed?: true;
};
type SettingsWrite = { kind: "saved" } | { kind: "failed"; error: unknown };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isBooleanRecord(value: unknown): value is Record<string, boolean> {
  return isRecord(value) && Object.values(value).every((entry) => typeof entry === "boolean");
}

function parseDaemonSettings(data: unknown): DaemonSettings {
  if (!isRecord(data) || !("proxy" in data)) {
    throw new Error("relayd returned invalid settings.");
  }
  const { proxy, network, auth, web } = data;
  if (
    !isRecord(proxy) ||
    (proxy.url !== null && typeof proxy.url !== "string") ||
    !isBooleanRecord(proxy.plugins) ||
    typeof proxy.urlManagedByEnv !== "boolean"
  ) {
    throw new Error("relayd returned invalid proxy settings.");
  }
  if (
    !isRecord(network) ||
    typeof network.allowLan !== "boolean" ||
    typeof network.port !== "number" ||
    !Number.isInteger(network.port) ||
    network.port < 1 || network.port > 65535 ||
    typeof network.effectiveListen !== "string" || !network.effectiveListen.trim() ||
    typeof network.managedByEnv !== "boolean" ||
    typeof network.requiresAuth !== "boolean" ||
    !isRecord(auth) ||
    typeof auth.hasPassword !== "boolean" ||
    typeof auth.authRequired !== "boolean" ||
    typeof auth.managedByEnv !== "boolean" ||
    !isRecord(web) ||
    typeof web.enabled !== "boolean" ||
    typeof web.effectiveEnabled !== "boolean" ||
    typeof web.dirReady !== "boolean" ||
    typeof web.managedByEnv !== "boolean"
  ) {
    throw new Error("relayd returned invalid settings.");
  }

  return {
    proxy: {
      url: proxy.url,
      plugins: proxy.plugins,
      urlManagedByEnv: proxy.urlManagedByEnv,
    },
    network: {
      allowLan: network.allowLan,
      port: network.port,
      effectiveListen: network.effectiveListen,
      managedByEnv: network.managedByEnv,
      requiresAuth: network.requiresAuth,
    },
    auth: {
      hasPassword: auth.hasPassword,
      authRequired: auth.authRequired,
      managedByEnv: auth.managedByEnv,
    },
    web: {
      enabled: web.enabled,
      effectiveEnabled: web.effectiveEnabled,
      dirReady: web.dirReady,
      managedByEnv: web.managedByEnv,
    },
  };
}

function getDaemonSettings(base: string, signal: AbortSignal): Promise<DaemonSettings> {
  return getDaemonConfig(base, signal).then(parseDaemonSettings);
}

export function createDaemonSettings() {
  let readGeneration = 0;
  let confirmation: AbortController | undefined;
  const settings = resource(
    () => ({ base: serverUrl(), version: refreshVersion() }),
    async ({ base }, { signal }): Promise<SettingsRead> => {
      readGeneration += 1;
      // Let the save settle first, including its read-back after a failed PATCH.
      await untracked(() => pendingWrites().get(base));
      signal.throwIfAborted();
      return { base, snapshot: await getDaemonSettings(base, signal) };
    },
  );
  cleanup(() => confirmation?.abort());

  const settled = () => {
    const data = settings();
    return settings.state() === "ready" && data?.base === serverUrl() ? data : undefined;
  };
  const current = () => settled()?.snapshot;
  const unconfirmed = () => settled()?.unconfirmed === true;
  const unavailable = () => settings.state() === "errored" || unconfirmed();
  const saving = () => pendingWrites().has(serverUrl());

  const save = async (patch: DaemonSettingsPatch): Promise<SettingsWrite | undefined> => {
    const { base, isCurrent } = captureSession();
    if (!current() || saving()) return;
    const check = new AbortController();
    confirmation = check;
    const generation = readGeneration;
    const active = () => !check.signal.aborted && isCurrent();
    const mutate = (data: SettingsRead) => {
      if (active() && generation === readGeneration) settings.mutate(data);
    };
    const request = Promise.resolve().then(async (): Promise<SettingsWrite | undefined> => {
      if (!isCurrent()) return;
      try {
        const snapshot = parseDaemonSettings(await patchDaemonConfig(base, patch));
        mutate({ base, snapshot });
        if (active()) return { kind: "saved" };
      } catch (error) {
        if (!active()) return;
        if (generation === readGeneration) {
          mutate({ base, snapshot: null });
          try {
            const snapshot = await getDaemonSettings(base, check.signal);
            mutate({ base, snapshot });
          } catch {
            mutate({ base, snapshot: null, unconfirmed: true });
          }
        }
        if (active()) return { kind: "failed", error };
      }
    });
    pendingWrites.update((writes) => new Map(writes).set(base, request));
    try {
      return await request;
    } finally {
      if (confirmation === check) confirmation = undefined;
      pendingWrites.update((writes) => {
        const remaining = new Map(writes);
        remaining.delete(base);
        return remaining;
      });
    }
  };

  return { current, unconfirmed, unavailable, retry: settings.refetch, save, saving };
}
