import { expect, open, test, type App, type StubRequest } from "nsh/test";
import appConfig from "../relay.config.json";
import type { Instance, InstanceState, PluginManifest, PluginState, Run } from "../src/api/types";

const BASE = "http://127.0.0.1:3000";
const WS_URL = "ws://127.0.0.1:3000/ws";
const VERSION_URL = `${BASE}/api/version?requirement=${encodeURIComponent(appConfig.relaydVersion)}`;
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
      [`GET ${BASE}/api/auth/status`]: () => ({
        body: { authRequired: false, authenticated: true },
      }),
      [`GET ${BASE}/api/plugins`]: () => ({ body: PLUGINS }),
      [STATES_URL]: () => {
        reads += 1;
        return { body: states, delay: stateDelayMs };
      },
      [`GET ${BASE}/api/plugin-installations`]: () => ({ body: [] }),
      [`GET ${BASE}/api/instances`]: () => ({ body: [] }),
      [`GET ${BASE}/api/instance-states`]: () => ({ body: [] }),
      [`GET ${BASE}/api/runs`]: () => ({ body: [] }),
      [`GET ${BASE}/api/config`]: () => ({
        body: {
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
        },
      }),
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

test("first snapshot retains listener health received before the instance exists locally", async () => {
  const instance: Instance = { id: "instance-1", pluginId: "demo", name: "Listener", config: {}, enabled: true };
  const state: InstanceState = { instanceId: instance.id, status: "running", lastError: null, listenerHealth: "starting" };
  const net = makeNetwork([], 1000);
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    host: { params: { wsEvent: { kind: "listener_health", instanceId: instance.id, data: { listenerHealth: "healthy" } } } },
    network: {
      ...net.routes,
      [`GET ${BASE}/api/instances`]: () => ({ body: [instance] }),
      [`GET ${BASE}/api/instance-states`]: () => ({ body: [state], delay: 3000 }),
    },
  });
  await app.press("label:Instances");
  await app.waitFor("Listener");
  expect(app.texts()).toContain("Healthy");
  expect(app.texts()).not.toContain("Starting");
});

const LIVE_RUN: Run = {
  id: "run-1",
  workflow: { id: "workflow-1", name: "Live run", enabled: true, steps: [] },
  trigger: null,
  status: "running",
  cursor: 0,
  approveAll: false,
  steps: [],
  artifacts: [],
  logs: ["repeated", "repeated"],
  quickActions: [],
  createdAt: 1700000000000,
};

test("continuous run events do not block bootstrap or cause repeated snapshot reads", async () => {
  const run = LIVE_RUN;
  const net = makeNetwork([{ pluginId: "demo", status: "ready", lastError: null }], 1000);
  let reads = 0;
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    host: { params: {
      wsEvent: { kind: "state", runId: run.id, data: { status: "completed", cursor: 1 } },
      wsEventInterval: 100,
    } },
    network: {
      ...net.routes,
      [`GET ${BASE}/api/workflows`]: () => ({ body: [run.workflow] }),
      [`GET ${BASE}/api/runs`]: () => {
        reads += 1;
        return { body: [run], delay: 1000 };
      },
      [`GET ${BASE}/api/runs/${run.id}`]: () => ({ body: { ...run, status: "completed", cursor: 1 } }),
    },
  });
  await app.press("label:Workflows");
  await app.waitFor("label:Workflow name");
  await app.press("label:Runs");
  await app.waitFor("Live run");
  await app.waitFor("Logs (2)");
  await app.clock?.runFor(3000);
  expect(app.texts()).toContain("Completed");
  expect(app.texts()).toContain("Logs (2)");
  expect(reads).toBe(1);
});

test("delayed copies of persisted logs are ignored by index, not text", async () => {
  const run = LIVE_RUN;
  const net = makeNetwork([], 1000);
  let hydrations = 0;
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    host: { params: {
      wsEvents: [
        { delay: 1500, event: { kind: "log", runId: run.id, data: { index: 1, line: "repeated" } } },
        { delay: 1600, event: { kind: "log", runId: run.id, data: { index: 2, line: "repeated" } } },
        { delay: 1700, event: { kind: "log", runId: run.id, data: { index: 2, line: "repeated" } } },
      ],
    } },
    network: {
      ...net.routes,
      [`GET ${BASE}/api/runs`]: () => ({ body: [run], delay: 1000 }),
      [`GET ${BASE}/api/runs/${run.id}`]: () => {
        hydrations += 1;
        return { body: run };
      },
    },
  });
  await app.press("label:Runs");
  await app.waitFor("Logs (3)");
  await app.clock?.runFor(1000);
  expect(app.texts()).toContain("Logs (3)");
  expect(hydrations).toBe(0);
});

test("a final run event during refresh loads the persisted step output without blocking bootstrap", async () => {
  const step = { id: "finish", instanceId: "demo-1", actionId: "run", params: {}, executionMode: "auto" as const };
  const run = { ...LIVE_RUN, workflow: { ...LIVE_RUN.workflow, steps: [step] } };
  const completed: Run = {
    ...run,
    status: "completed",
    cursor: 1,
    steps: [{ id: step.id, status: "completed", resolvedConfig: {}, output: "persisted-final-output" }],
  };
  const net = makeNetwork([], 1000);
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    host: { params: { wsEvent: { kind: "state", runId: run.id, data: { status: "completed", cursor: 1 } } } },
    network: {
      ...net.routes,
      [`GET ${BASE}/api/runs`]: () => ({ body: [run], delay: 1000 }),
      [`GET ${BASE}/api/runs/${run.id}`]: () => ({ body: completed, delay: 2000 }),
    },
  });
  await app.press("label:Runs");
  await app.waitFor("Live run");
  expect(app.texts()).toContain("Completed");
  await app.press("label:Toggle step finish details");
  expect(app.texts()).not.toContain('"persisted-final-output"');
  await app.waitFor('"persisted-final-output"');
});

test("an indexed log gap hydrates just that run", async () => {
  const run = LIVE_RUN;
  const net = makeNetwork([], 1000);
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    host: { params: { wsEvents: [
      { delay: 1500, event: { kind: "log", runId: run.id, data: { index: 3, line: "last" } } },
    ] } },
    network: {
      ...net.routes,
      [`GET ${BASE}/api/runs`]: () => ({ body: [run] }),
      [`GET ${BASE}/api/runs/${run.id}`]: () => ({ body: { ...run, logs: [...run.logs, "gap", "last"] } }),
    },
  });
  await app.press("label:Runs");
  await app.waitFor("Logs (4)");
});

test("missing plugin status is not labelled Stopped", async () => {
  const { app } = await openPlugins([
    { pluginId: "demo", status: "ready", lastError: null },
  ]);

  expect(pluginRowStatuses(app, "demo")).toContain("Ready");
  expect(pluginRowStatuses(app, "mattermost")).not.toContain("Stopped");
  expect(pluginRowStatuses(app, "mattermost")).toContain("Status unavailable");
});
