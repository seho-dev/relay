import { expect, open, test, type StubRequest } from "nsh/test";
import appConfig from "../relay.config.json";
import type { DaemonSettings, DaemonSettingsPatch, PluginManifest } from "../src/api/types";

const BASE = "http://127.0.0.1:3000";
const VERSION_URL = `${BASE}/api/version?requirement=${encodeURIComponent(appConfig.relaydVersion)}`;
const PROXY_URL = "http://127.0.0.1:8787";

function network({ failProxyPatch = false, patchDelay = 0 } = {}) {
  const writes: { method: string; url: string; body: unknown }[] = [];
  let reads = 0;
  let snapshot: DaemonSettings = {
    proxy: { url: null, plugins: {}, urlManagedByEnv: false },
    network: {
      allowLan: false,
      port: 3000,
      effectiveListen: "127.0.0.1:3000",
      managedByEnv: false,
      requiresAuth: false,
    },
    auth: { hasPassword: false, authRequired: false, managedByEnv: false },
    web: {
      enabled: false,
      effectiveEnabled: false,
      dirReady: true,
      managedByEnv: false,
    },
  };
  const record = (req: StubRequest) => {
    writes.push({
      method: req.method,
      url: req.url,
      body: JSON.parse(req.body ?? "{}"),
    });
  };
  const demo: PluginManifest = {
    id: "demo",
    protocolVersion: 1,
    hostVersion: "^0.1",
    type: null,
    name: "Demo",
    configSchema: { type: "object", properties: {} },
    triggers: [],
    actions: [],
    quickActions: [],
  };
  return {
    writes,
    settingsReads: () => reads,
    setEnvProxy: (url: string) => {
      snapshot = { ...snapshot, proxy: { ...snapshot.proxy, url, urlManagedByEnv: true } };
    },
    routes: {
      [VERSION_URL]: () => ({ body: { version: "0.1.0", compatible: true } }),
      [`GET ${BASE}/api/auth/status`]: () => ({
        body: { authRequired: false, authenticated: true },
      }),
      [`GET ${BASE}/api/plugins`]: () => ({ body: [demo] }),
      [`GET ${BASE}/api/plugin-states`]: () => ({ body: [] }),
      [`GET ${BASE}/api/plugin-installations`]: () => ({ body: [] }),
      [`GET ${BASE}/api/instances`]: () => ({ body: [] }),
      [`GET ${BASE}/api/instance-states`]: () => ({ body: [] }),
      [`GET ${BASE}/api/runs`]: () => ({ body: [] }),
      [`GET ${BASE}/api/config`]: () => {
        reads += 1;
        return { body: snapshot };
      },
      [`PATCH ${BASE}/api/config`]: (req: StubRequest) => {
        record(req);
        const patch = JSON.parse(req.body ?? "{}") as DaemonSettingsPatch;
        snapshot = {
          ...snapshot,
          web: { ...snapshot.web, ...patch.web },
          proxy: {
            ...snapshot.proxy,
            url: patch.proxy && "url" in patch.proxy ? patch.proxy.url ?? null : snapshot.proxy.url,
            plugins: { ...snapshot.proxy.plugins, ...(patch.proxy?.plugins ?? {}) },
          },
        };
        return failProxyPatch
          ? { status: 500, body: { error: "response lost" } }
          : { body: snapshot, delay: patchDelay };
      },
    },
  };
}

test("saves proxy address and per-plugin opt-in", async () => {
  const net = network();
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Settings");
  await app.waitFor("id:proxy-address");
  await app.type("id:proxy-address", PROXY_URL);
  await app.press("id:save-proxy");
  await app.waitFor("Proxy saved. Restart relayd to apply changes.");

  await app.press("label:Plugins");
  await app.waitFor("id:plugin-proxy-demo");
  await app.press("id:plugin-proxy-demo");
  await app.waitFor("Proxy preference saved. Restart relayd to apply changes.");

  expect(net.writes).toEqual([
    {
      method: "PATCH",
      url: `${BASE}/api/config`,
      body: { proxy: { url: PROXY_URL } },
    },
    {
      method: "PATCH",
      url: `${BASE}/api/config`,
      body: { proxy: { plugins: { demo: true } } },
    },
  ]);
});

test("rehydrates a committed proxy after a failed response without claiming success", async () => {
  const net = network({ failProxyPatch: true });
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Settings");
  await app.waitFor("id:proxy-address");
  await app.type("id:proxy-address", PROXY_URL);
  await app.press("id:save-proxy");
  await app.waitFor(
    "Save not confirmed. relayd reports the requested proxy address. Verify after restarting relayd.",
  );
  await app.press("label:Dismiss notification");
  expect(app.shows("text:/Save not confirmed/")).toBe(false);
  expect(app.value("label:Proxy address")).toBe(PROXY_URL);
  await app.waitFor("Proxy saved. Restart relayd to apply changes.", {
    state: "gone",
  });

  await app.press("label:Plugins");
  await app.press("label:Settings");
  await app.waitFor("id:proxy-address");
  expect(app.value("label:Proxy address")).toBe(PROXY_URL);
});

test("waits for in-flight settings writes when navigating between Settings and Plugins", async () => {
  const patchDelay = 2500;
  const net = network({ patchDelay });
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    network: net.routes,
  });

  await app.press("label:Settings");
  await app.waitFor("id:proxy-address");
  await app.type("id:proxy-address", PROXY_URL);
  await app.press("id:save-proxy");
  await app.waitUntil(() => net.writes.length === 1);
  const readsBeforePlugins = net.settingsReads();

  await app.press("label:Plugins");
  await app.waitFor("Demo");
  await app.clock?.runFor(100);
  expect(net.settingsReads()).toBe(readsBeforePlugins);
  expect(app.shows("Loading proxy settings…")).toBe(true);
  expect(app.shows("id:plugin-proxy-demo")).toBe(false);

  await app.clock?.runFor(patchDelay);
  await app.waitFor("Only traffic that honors proxy settings will use it.");
  await app.press("id:plugin-proxy-demo");
  await app.waitUntil(() => net.writes.length === 2);
  const readsBeforeSettings = net.settingsReads();

  await app.press("label:Settings");
  await app.clock?.runFor(100);
  expect(net.settingsReads()).toBe(readsBeforeSettings);
  expect(app.shows("Loading relayd settings…")).toBe(true);
  expect(app.shows("id:web-enabled-switch")).toBe(false);

  await app.clock?.runFor(patchDelay);
  await app.waitFor("id:proxy-address");
  expect(app.value("id:proxy-address")).toBe(PROXY_URL);
  expect(net.writes.map((write) => write.body)).toEqual([
    { proxy: { url: PROXY_URL } },
    { proxy: { plugins: { demo: true } } },
  ]);
});

test("shows the effective env-managed proxy over an existing draft without blocking plugin opt-in", async () => {
  const net = network();
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  const draft = "http://127.0.0.1:9090";
  await app.press("label:Settings");
  await app.waitFor("id:proxy-address");
  await app.type("id:proxy-address", draft);
  expect(app.value("id:proxy-address")).toBe(draft);
  net.setEnvProxy(PROXY_URL);
  await app.press("id:web-enabled-switch");
  await app.waitFor("Managed by env");
  expect(app.value("id:proxy-address")).toBe(PROXY_URL);
  expect(app.enabled("id:save-proxy")).toBe(false);

  await app.press("label:Plugins");
  await app.waitFor("id:plugin-proxy-demo");
  await app.press("id:plugin-proxy-demo");
  await app.waitFor("Proxy preference saved. Restart relayd to apply changes.");
  expect(net.writes.map((write) => write.body)).toEqual([
    { web: { enabled: true } },
    { proxy: { plugins: { demo: true } } },
  ]);
});
