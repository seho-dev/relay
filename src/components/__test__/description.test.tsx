import { expect, open, test, type StubRequest } from "nsh/test";
import appConfig from "../../../relay.config.json";
import { listVariableFields } from "../../api/variables";
import type {
  Instance,
  InstanceState,
  PluginInstallation,
  PluginManifest,
  PluginState,
  Workflow,
} from "../../api/types";

const base = "http://127.0.0.1:3000";
const VERSION_URL = `${base}/api/version?requirement=${encodeURIComponent(appConfig.relaydVersion)}`;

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
          message: { type: "string", title: "Incoming message", description: "Human-readable message text" },
          blank: { type: "string", title: "Blank description", description: "   " },
          plain: { type: "string", title: "Plain field" },
        },
      },
    }],
    actions: [{
      id: "demo.produce",
      name: "Produce",
      schema: {
        type: "object",
        properties: {
          text: { type: "string", title: "Text", description: "Text to emit" },
          count: { type: "integer", title: "Count", description: "   " },
          other: { type: "string", title: "Other" },
        },
      },
      outputSchema: {
        type: "object",
        properties: {
          "a b": { type: "string", description: "Nested output description" },
        },
      },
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
    steps: [{
      id: "produce",
      instanceId: "inst-demo",
      actionId: "demo.produce",
      params: { text: "Prefix " },
      executionMode: "auto",
    }],
  }];
  return {
    plugin,
    routes: {
      [VERSION_URL]: () => ({ body: { version: "0.1.0", compatible: true } }),
      [`GET ${base}/api/auth/status`]: () => ({
        body: { authRequired: false, authenticated: true },
      }),
      [`GET ${base}/api/plugins`]: () => ({ body: [plugin] }),
      [`GET ${base}/api/plugin-states`]: () => ({ body: [{ pluginId: "demo", status: "ready", lastError: null } satisfies PluginState] }),
      [`GET ${base}/api/plugin-installations`]: () => ({ body: [{ pluginId: "demo", pendingRemoval: false, restartRequired: false } satisfies PluginInstallation] }),
      [`GET ${base}/api/instances`]: () => ({ body: instances }),
      [`GET ${base}/api/instance-states`]: () => ({ body: [{ instanceId: "inst-demo", status: "running", lastError: null } satisfies InstanceState] }),
      [`GET ${base}/api/runs`]: () => ({ body: [] }),
      [`GET ${base}/api/workflows`]: () => ({ body: workflows }),
      [`PUT ${base}/api/workflows/wf-1`]: (req: StubRequest) => ({ body: JSON.parse(req.body ?? "{}") }),
    },
  };
}

test("listVariableFields carries optional descriptions and leaves absent ones empty", () => {
  const { plugin } = fixture();
  const fields = listVariableFields(
    { outputSchema: plugin.triggers[0].outputSchema },
    [{ id: "produce", outputSchema: plugin.actions[0].outputSchema }],
  );
  expect(fields.find((field) => field.path === "trigger.message")?.description).toBe("Human-readable message text");
  expect(fields.find((field) => field.path === 'steps.produce.output["a b"]')?.description).toBe("Nested output description");
  expect(fields.find((field) => field.path === "trigger.plain")?.description).toBeUndefined();
  expect(fields.find((field) => field.path === "trigger.blank")?.description?.trim() || undefined).toBeUndefined();
});

test("field help and variable menu show only meaningful descriptions; insert appends described variables", async () => {
  const net = fixture();
  const app = await open("../../../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Workflows");
  await app.waitFor("Triage Pipeline");
  await app.waitFor("label:Text");

  expect(app.shows("label:Help for Text: Text to emit")).toBe(true);
  expect(app.shows("text:Text to emit")).toBe(false);
  await app.hover("label:Help for Text: Text to emit");
  await app.waitFor("text:Text to emit");
  await app.press("label:Help for Text: Text to emit");
  expect(app.shows("text:Text to emit")).toBe(true);
  expect(app.shows("label:/Help for (Count|Other)/")).toBe(false);

  await app.hover("label:Workflow name");
  await app.press("label:Insert variable in Text");
  await app.waitFor("Incoming message");
  expect(app.texts()).toContain("Human-readable message text");
  expect(app.texts()).toContain("Blank description");
  expect(app.texts()).toContain("Plain field");
  expect(app.texts()).not.toContain("   ");

  await app.press("text:/Incoming message/");
  expect(app.value("label:Text")).toBe("Prefix {{ trigger.message }}");

  await app.press("label:Insert variable in Text");
  await app.press("text:/Blank description/");
  expect(app.value("label:Text")).toBe("Prefix {{ trigger.message }}{{ trigger.blank }}");
});
