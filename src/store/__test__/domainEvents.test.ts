import { expect, test } from "nsh/test";
import type { InstanceState, PluginState, Run } from "../../api/types";
import {
  applyInstanceEvent,
  applyListenerHealthEvent,
  instanceStates,
  replaceInstanceStates,
} from "../instances";
import { applyPluginEvent, pluginStates, replacePluginStates } from "../plugins";
import { appendRunLog, hydrateRun, patchRunFromEvent, replaceRuns, runs, upsertRun } from "../runs";

function makeRun(id: string, overrides: Partial<Run> = {}): Run {
  return {
    id,
    workflow: {
      id: "wf-1",
      name: "Triage",
      enabled: true,
      trigger: null,
      steps: [],
    },
    trigger: null,
    status: "running",
    cursor: 0,
    approveAll: false,
    steps: [],
    artifacts: [],
    logs: [],
    quickActions: [],
    error: null,
    createdAt: 1700000000000,
    ...overrides,
  };
}

function pluginState(pluginId: string): PluginState | undefined {
  return pluginStates().find((s) => s.pluginId === pluginId);
}

function instanceState(instanceId: string): InstanceState | undefined {
  return instanceStates().find((s) => s.instanceId === instanceId);
}

test("plugin event upserts the plugin state", () => {
  replacePluginStates([{ pluginId: "demo", status: "ready", lastError: null }]);

  applyPluginEvent("demo", { status: "failed", lastError: "boom" });
  expect(pluginStates()).toHaveLength(1);
  expect(pluginState("demo")).toBeDefined();
  expect(pluginState("demo")).toMatchObject({
    status: "failed",
    lastError: "boom",
  });

  applyPluginEvent("acme", { status: "ready" });
  expect(pluginStates()).toHaveLength(2);
  expect(pluginState("acme")).toBeDefined();
  expect(pluginState("acme")).toMatchObject({ status: "ready", lastError: null });
});

test("instance event updates status and listener health", () => {
  replaceInstanceStates([
    {
      instanceId: "inst-1",
      status: "running",
      lastError: null,
      listenerHealth: "healthy",
    },
  ]);

  applyInstanceEvent("inst-1", {
    status: "failed",
    lastError: "boom",
    listenerHealth: "degraded",
  });
  expect(instanceState("inst-1")).toBeDefined();
  expect(instanceState("inst-1")).toMatchObject({
    status: "failed",
    lastError: "boom",
    listenerHealth: "degraded",
  });

  applyListenerHealthEvent("inst-1", { listenerHealth: "failed" });
  expect(instanceState("inst-1")?.listenerHealth).toBe("failed");
  expect(instanceState("inst-1")?.status).toBe("failed");

  applyInstanceEvent("inst-2", { status: "running" });
  expect(instanceStates()).toHaveLength(2);
  expect(instanceState("inst-2")).toBeDefined();
  expect(instanceState("inst-2")).toMatchObject({
    status: "running",
    lastError: null,
  });
});

test("run logs append by index and report gaps without adding placeholders", () => {
  replaceRuns([makeRun("run-1", { logs: ["seeded"] })]);

  expect(appendRunLog("run-1", 0, "seeded")).toBe(true);
  expect(appendRunLog("run-1", 1, "seeded")).toBe(true);
  expect(appendRunLog("run-1", 3, "not yet contiguous")).toBe(false);
  expect(appendRunLog("run-unknown", 0, "unknown")).toBe(false);
  expect(runs()[0].logs).toEqual(["seeded", "seeded"]);
});

test("run state event patches the run before the snapshot arrives", async () => {
  replaceRuns([makeRun("run-1", { status: "running", cursor: 0 })]);

  let release!: (run: Run) => void;
  const snapshot = new Promise<Run>((resolve) => {
    release = resolve;
  });
  patchRunFromEvent("run-1", { status: "completed", cursor: 3 });
  const pending = hydrateRun("run-1", () => snapshot, new AbortController().signal);

  expect(runs()[0].status).toBe("completed");
  expect(runs()[0].cursor).toBe(3);

  release(
    makeRun("run-1", { status: "failed", cursor: 7, logs: ["server log"] }),
  );
  await pending;

  expect(runs()[0].status).toBe("failed");
  expect(runs()[0].logs).toEqual(["server log"]);
});

test("concurrent unknown run events hydrate independent IDs", async () => {
  replaceRuns([]);
  const { signal } = new AbortController();
  let release!: (run: Run) => void;
  const first = hydrateRun("run-a", () => new Promise((resolve) => { release = resolve; }), signal);
  await hydrateRun("run-b", async () => makeRun("run-b"), signal);
  release(makeRun("run-a"));
  await first;

  expect(runs().map((r) => r.id)).toEqual(["run-a", "run-b"]);
});

test("superseded hydration cannot overwrite another response, a full run, or a cleared session", async () => {
  const run = makeRun("run-1");
  const { signal } = new AbortController();
  replaceRuns([run]);
  let release!: (run: Run) => void;
  const delayed = () => hydrateRun(run.id, () => new Promise((resolve) => { release = resolve; }), signal);
  let pending = delayed();
  await hydrateRun(run.id, async () => ({ ...run, status: "completed" }), signal);
  release(run);
  await pending;
  expect(runs()[0].status).toBe("completed");

  pending = delayed();
  upsertRun({ ...run, status: "archived" });
  release(run);
  await pending;
  expect(runs()[0].status).toBe("archived");

  pending = delayed();
  replaceRuns([]);
  release(run);
  await pending;
  expect(runs()).toEqual([]);
});
