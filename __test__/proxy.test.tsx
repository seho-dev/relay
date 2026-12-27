import { expect, open, test, type StubRequest } from "nsh/test";
import type { PluginManifest } from "../src/api/types";

const BASE = "http://127.0.0.1:3000";
const VERSION_URL = `${BASE}/api/version?requirement=%3E%3D0.1.0`;
const PROXY_URL = "http://127.0.0.1:8787";

type Settings = { proxy: { url: string | null; plugins: Record<string, boolean> } };
type SettingsPatch = { proxy?: { url?: string | null; plugins?: Record<string, boolean> } };

function network(failProxyPatch = false) {
  const writes: { method: string; url: string; body: unknown }[] = [];
  let snapshot: Settings = { proxy: { url: null, plugins: {} } };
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
    routes: {
      [VERSION_URL]: () => ({ body: { version: "0.1.0", compatible: true } }),
      [`GET ${BASE}/api/plugins`]: () => ({ body: [demo] }),
      [`GET ${BASE}/api/plugin-states`]: () => ({ body: [] }),
      [`GET ${BASE}/api/plugin-installations`]: () => ({ body: [] }),
      [`GET ${BASE}/api/instances`]: () => ({ body: [] }),
      [`GET ${BASE}/api/instance-states`]: () => ({ body: [] }),
      [`GET ${BASE}/api/runs`]: () => ({ body: [] }),
      [`GET ${BASE}/api/settings`]: () => ({ body: snapshot }),
      [`PATCH ${BASE}/api/settings`]: (req: StubRequest) => {
        record(req);
        const patch = JSON.parse(req.body ?? "{}") as SettingsPatch;
        snapshot = {
          proxy: {
            url: patch.proxy && "url" in patch.proxy ? patch.proxy.url ?? null : snapshot.proxy.url,
            plugins: { ...snapshot.proxy.plugins, ...(patch.proxy?.plugins ?? {}) },
          },
        };
        return failProxyPatch
          ? { status: 500, body: { error: "response lost" } }
          : { body: snapshot };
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
  await app.waitFor("Demo");
  await app.press("id:plugin-proxy-demo");
  await app.waitFor("Proxy preference saved. Restart relayd to apply changes.");

  expect(net.writes).toEqual([
    {
      method: "PATCH",
      url: `${BASE}/api/settings`,
      body: { proxy: { url: PROXY_URL } },
    },
    {
      method: "PATCH",
      url: `${BASE}/api/settings`,
      body: { proxy: { plugins: { demo: true } } },
    },
  ]);
});

test("rehydrates a committed proxy after a failed response without claiming success", async () => {
  const net = network(true);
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
  expect(app.value("label:Proxy address")).toBe(PROXY_URL);
  await app.waitFor("Proxy saved. Restart relayd to apply changes.", {
    state: "gone",
  });

  await app.press("label:Plugins");
  await app.press("label:Settings");
  await app.waitFor("id:proxy-address");
  expect(app.value("label:Proxy address")).toBe(PROXY_URL);
});
