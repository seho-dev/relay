import { expect, open, test, type App, type StubRequest } from "nsh/test";
import type { PluginManifest, PluginState } from "../src/api/types";

const BASE = "http://127.0.0.1:3000";
const WS_URL = "ws://127.0.0.1:3000/ws";
const VERSION_URL = `${BASE}/api/version?requirement=%3E%3D0.1.0`;
const STATES_URL = `GET ${BASE}/api/plugin-states`;

const PLUGINS: PluginManifest[] = [
  {
    id: "demo",
    protocolVersion: 1,
    hostVersion: "^0.1",
    type: null,
    name: "Demo",
    configSchema: { type: "object", properties: {} },
    triggers: [],
    actions: [],
    quickActions: [],
  },
  {
    id: "mattermost",
    protocolVersion: 1,
    hostVersion: "^0.1",
    type: null,
    name: "Mattermost",
    configSchema: { type: "object", properties: {} },
    triggers: [],
    actions: [],
    quickActions: [],
  },
];

function pluginRowStatuses(app: App, pluginId: string): string[] {
  const texts = app.texts();
  const start = texts.indexOf(pluginId);
  expect(start).toBeGreaterThan(-1);
  const statuses: string[] = [];
  for (let i = start + 1; i < texts.length; i++) {
    const text = texts[i];
    if (text.endsWith(" instances") || text === "Demo" || text === "Mattermost") break;
    statuses.push(text);
  }
  return statuses;
}

function makeNetwork(states: PluginState[], stateDelayMs = 0) {
  let reads = 0;
  const wsUrls: string[] = [];
  return {
    reads: () => reads,
    wsUrls: () => wsUrls,
    setStatus: (pluginId: string, status: PluginState["status"]) => {
      const found = states.find((s) => s.pluginId === pluginId);
      if (found) found.status = status;
      else states.push({ pluginId, status, lastError: null });
    },
    routes: {
      [`GET ${BASE}/__ws-open*`]: (req: StubRequest) => {
        wsUrls.push(decodeURIComponent(req.url.split("url=")[1] ?? ""));
        return { body: {} };
      },
      [VERSION_URL]: () => ({ body: { version: "0.1.0", compatible: true } }),
      [`GET ${BASE}/api/plugins`]: () => ({ body: PLUGINS }),
      [STATES_URL]: () => {
        reads += 1;
        return { body: states, delay: stateDelayMs };
      },
      [`GET ${BASE}/api/plugin-installations`]: () => ({ body: [] }),
      [`GET ${BASE}/api/instances`]: () => ({ body: [] }),
      [`GET ${BASE}/api/instance-states`]: () => ({ body: [] }),
      [`GET ${BASE}/api/runs`]: () => ({ body: [] }),
      [`GET ${BASE}/api/settings`]: () => ({ body: { proxy: { url: null, plugins: {} } } }),
    },
  };
}

async function openPlugins(
  states: PluginState[],
  options: { stateDelayMs?: number; wsEvent?: unknown } = {},
) {
  const net = makeNetwork(states, options.stateDelayMs ?? 0);
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    host: { params: options.wsEvent === undefined ? {} : { wsEvent: options.wsEvent } },
    network: net.routes,
  });
  await app.press("label:Plugins");
  await app.waitFor("Mattermost");
  return { app, net };
}

test("WebSocket reconnect resyncs plugin states without a live ready event or Refresh", async () => {
  const { app, net } = await openPlugins([
    { pluginId: "demo", status: "ready", lastError: null },
    { pluginId: "mattermost", status: "stopped", lastError: null },
  ]);

  expect(pluginRowStatuses(app, "demo")).toContain("Ready");
  expect(pluginRowStatuses(app, "mattermost")).toContain("Stopped");
  await app.waitUntil(() => net.wsUrls().length >= 1);
  expect(net.wsUrls()[0]).toBe(WS_URL);
  const initialReads = net.reads();

  // Only the server's snapshot changes; no live ready event is emitted.
  net.setStatus("mattermost", "ready");
  expect(pluginRowStatuses(app, "mattermost")).toContain("Stopped");

  await app.host.send("ws-test", { action: "close" });
  await app.waitUntil(() => net.wsUrls().length >= 2);
  await app.waitUntil(() => pluginRowStatuses(app, "mattermost").includes("Ready"));

  expect(net.wsUrls()).toEqual([WS_URL, WS_URL]);
  expect(net.reads()).toBeGreaterThan(initialReads);
  expect(pluginRowStatuses(app, "mattermost")).not.toContain("Stopped");
  expect(pluginRowStatuses(app, "demo")).toContain("Ready");
});

test("a live plugin event is not rolled back by a stale HTTP snapshot", async () => {
  const { app } = await openPlugins(
    [
      { pluginId: "demo", status: "ready", lastError: null },
      { pluginId: "mattermost", status: "stopped", lastError: null },
    ],
    {
      // Stale snapshot resolves after the live plugin event at 500 ms.
      stateDelayMs: 3000,
      wsEvent: { kind: "plugin", pluginId: "mattermost", data: { status: "ready" } },
    },
  );

  await app.waitUntil(() => pluginRowStatuses(app, "mattermost").includes("Ready"));
  await app.clock?.runFor(3500);
  expect(pluginRowStatuses(app, "mattermost")).toContain("Ready");
  expect(pluginRowStatuses(app, "mattermost")).not.toContain("Stopped");
});

test("missing plugin status is not labelled Stopped", async () => {
  const { app } = await openPlugins([
    { pluginId: "demo", status: "ready", lastError: null },
  ]);

  expect(pluginRowStatuses(app, "demo")).toContain("Ready");
  expect(pluginRowStatuses(app, "mattermost")).not.toContain("Stopped");
  expect(pluginRowStatuses(app, "mattermost")).toContain("Status unavailable");
});
