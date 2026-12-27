import { expect, test } from "nsh/test";
import type * as runsApi from "../../api/runs";
import type { InstanceState, PluginState, Run } from "../../api/types";
import {
  applyInstanceEvent,
  applyListenerHealthEvent,
  instanceStates,
  replaceInstanceStates,
} from "../instances";
import { applyPluginEvent, pluginStates, replacePluginStates } from "../plugins";
import { appendRunLog, replaceRuns, runs, updateRunFromEvent } from "../runs";

type RunApi = Pick<typeof runsApi, "getRun" | "listRuns">;

const BASE = "http://relay.test:4000";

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

function runApi(over: {
  getRun?: RunApi["getRun"];
  listRuns?: RunApi["listRuns"];
}): RunApi {
  return {
    getRun:
      over.getRun ??
      (async () => {
        throw new Error("getRun was not expected");
      }),
    listRuns: over.listRuns ?? (async () => []),
  };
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

test("run log event appends a line to the run", () => {
  replaceRuns([makeRun("run-1", { logs: ["seeded"] })]);

  appendRunLog("run-1", "step started");
  expect(runs()[0].logs).toEqual(["seeded", "step started"]);

  appendRunLog("run-unknown", "ignored");
  expect(runs()).toHaveLength(1);
});

test("run state event patches the run before the snapshot arrives", async () => {
  replaceRuns([makeRun("run-1", { status: "running", cursor: 0 })]);

  let release!: (run: Run) => void;
  const snapshot = new Promise<Run>((resolve) => {
    release = resolve;
  });
  const asked: { base: string; id: string }[] = [];
  const api = runApi({
    getRun: async (base: string, id: string) => {
      asked.push({ base, id });
      return snapshot;
    },
  });

  const pending = updateRunFromEvent(
    "run-1",
    { status: "completed", cursor: 3 },
    BASE,
    api,
  );

  expect(runs()[0].status).toBe("completed");
  expect(runs()[0].cursor).toBe(3);

  release(
    makeRun("run-1", { status: "failed", cursor: 7, logs: ["server log"] }),
  );
  await pending;

  expect(asked).toEqual([{ base: BASE, id: "run-1" }]);
  expect(runs()[0].status).toBe("failed");
  expect(runs()[0].logs).toEqual(["server log"]);
});

test("unknown run event hydrates the whole run list", async () => {
  replaceRuns([]);

  const asked: { base: string; id: string }[] = [];
  const listed: string[] = [];
  const api = runApi({
    getRun: async (base: string, id: string) => {
      asked.push({ base, id });
      throw new Error("getRun was not expected");
    },
    listRuns: async (base: string) => {
      listed.push(base);
      return [makeRun("run-a"), makeRun("run-b")];
    },
  });

  await updateRunFromEvent("run-unknown", { status: "running" }, BASE, api);

  expect(asked).toEqual([]);
  expect(listed).toEqual([BASE]);
  expect(runs().map((r) => r.id)).toEqual(["run-a", "run-b"]);
});
