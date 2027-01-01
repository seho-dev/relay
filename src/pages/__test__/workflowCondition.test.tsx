import { expect, open, test, type StubRequest } from "nsh/test";
import appConfig from "../../../relay.config.json";
import type {
  Instance,
  InstanceState,
  PluginInstallation,
  PluginManifest,
  PluginState,
  Workflow,
} from "../../api/types";

const base = "http://127.0.0.1:3000";
const versionUrl = `${base}/api/version?requirement=${encodeURIComponent(appConfig.relaydVersion)}`;

function fixture() {
  const plugin: PluginManifest = {
    id: "demo",
    protocolVersion: 1,
    hostVersion: "^0.1",
    type: null,
    name: "Demo",
    configSchema: { type: "object", properties: {} },
    triggers: [{
      id: "demo.ping",
      name: "Ping",
      outputSchema: {
        type: "object",
        properties: {
          message: { type: "string", title: "Incoming message" },
          count: { type: "integer", title: "Incoming count" },
        },
      },
    }],
    actions: [{
      id: "demo.produce",
      name: "Produce",
      schema: { type: "object", properties: { text: { type: "string", title: "Text" } } },
    }],
    quickActions: [],
  };
  const instances: Instance[] = [{
    id: "inst-demo",
    pluginId: "demo",
    name: "Local Demo",
    config: { name: "alpha" },
    enabled: true,
  }];
  const workflows: Workflow[] = [{
    id: "wf-1",
    name: "Triage Pipeline",
    enabled: true,
    trigger: { instanceId: "inst-demo", triggerId: "demo.ping" },
    steps: [
      {
        id: "produce",
        instanceId: "inst-demo",
        actionId: "demo.produce",
        params: { text: "Got " },
        executionMode: "auto",
      },
    ],
  }];
  const captured: StubRequest[] = [];
  return {
    workflows,
    captured,
    routes: {
      [versionUrl]: () => ({ body: { version: "0.1.0", compatible: true } }),
      [`GET ${base}/api/auth/status`]: () => ({
        body: { authRequired: false, authenticated: true },
      }),
      [`GET ${base}/api/plugins`]: () => ({ body: [plugin] }),
      [`GET ${base}/api/plugin-states`]: () => ({ body: [{ pluginId: "demo", status: "ready", lastError: null } satisfies PluginState] }),
      [`GET ${base}/api/plugin-installations`]: () => ({ body: [{ pluginId: "demo", pendingRemoval: false, restartRequired: false } satisfies PluginInstallation] }),
      [`GET ${base}/api/instances`]: () => ({ body: instances }),
      [`GET ${base}/api/instance-states`]: () => ({ body: [{ instanceId: "inst-demo", status: "running", lastError: null } satisfies InstanceState] }),
      [`GET ${base}/api/runs`]: () => ({ body: [] }),
      [`GET ${base}/api/workflows`]: (req: StubRequest) => {
        captured.push(req);
        return { body: workflows };
      },
      [`PUT ${base}/api/workflows/wf-1`]: (req: StubRequest) => {
        captured.push(req);
        const saved = JSON.parse(req.body ?? "{}") as Workflow;
        workflows[0] = saved;
        return { body: saved };
      },
    },
  };
}

test("WorkflowsPage composes param variables, saves when/whenFalse, and reloads visual rows", async () => {
  const net = fixture();
  const app = await open("../../../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Workflows");
  await app.waitFor("Triage Pipeline");
  expect(app.value("label:Text")).toBe("Got ");

  await app.press("Add condition");
  await app.press("label:Rule 1 variable");
  await app.press("Incoming message");
  await app.type("label:Rule 1 value", "hello");
  await app.press("Add rule");
  await app.press("label:Rule 2 variable");
  await app.press("Incoming count >> nth=1");
  await app.type("label:Rule 2 value", "3");
  await app.press("label:Match rules");
  await app.press("Any rule matches (OR)");
  await app.press("label:If the condition is false");
  await app.press("End this run");
  await app.press("label:Insert variable in Text");
  await app.press("Incoming message");
  expect(app.value("label:Text")).toBe("Got {{ trigger.message }}");
  await app.press("Save workflow");

  await app.waitUntil(() =>
    net.captured.some((r) => r.method === "PUT" && r.url.endsWith("/api/workflows/wf-1")),
  );
  const saved = JSON.parse(net.captured.find((r) => r.method === "PUT")!.body ?? "{}") as Workflow;
  expect(saved.steps[0].params.text).toBe("Got {{ trigger.message }}");
  expect(saved.steps[0].when).toBe('(trigger.message == "hello") or (trigger.count == 3)');
  expect(saved.steps[0].whenFalse).toBe("stop");

  const loads = () => net.captured.filter((r) => r.method === "GET").length;
  const before = loads();
  await app.keyboard.press("mod+r");
  await app.waitUntil(() => loads() > before);
  await app.waitFor("label:Rule 2 variable");
  expect(app.value("label:Rule 1 value")).toBe("hello");
  expect(app.value("label:Rule 2 value")).toBe("3");
  expect(app.value("label:Text")).toBe("Got {{ trigger.message }}");
  expect(app.shows("Trigger event · Incoming message")).toBe(true);
  expect(app.shows("Any rule matches (OR)")).toBe(true);
  expect(app.shows("End this run")).toBe(true);

  await app.press("label:If the condition is false");
  await app.press("Skip this step and continue");
  await app.press("Save workflow");
  await app.waitUntil(() =>
    net.captured.filter((r) => r.method === "PUT").length > 1,
  );
  const skipped = JSON.parse(
    net.captured.filter((r) => r.method === "PUT").at(-1)!.body ?? "{}",
  ) as Workflow;
  expect(skipped.steps[0].when).toBe('(trigger.message == "hello") or (trigger.count == 3)');
  expect(skipped.steps[0].whenFalse).toBe("skip");
});
