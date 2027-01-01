import { expect, open, test, type AccessibilityNode, type StubRequest } from "nsh/test";
import appConfig from "../relay.config.json";
import type {
  DaemonSettings,
  Instance,
  InstanceState,
  PluginInstallation,
  PluginManifest,
  PluginState,
  Run,
  Workflow,
} from "../src/api/types";

const VERSION_URL = `http://127.0.0.1:3000/api/version?requirement=${encodeURIComponent(appConfig.relaydVersion)}`;

function fixtures() {
  const plugins: PluginManifest[] = [
    {
      id: "demo",
      protocolVersion: 1,
      hostVersion: "^0.1",
      type: null,
      name: "Demo",
      configSchema: {
        type: "object",
        properties: {
          name: { type: "string", title: "Name", "x-widget": "text" },
          token: { type: "string", title: "Token", "x-widget": "secret" },
          prefix: { type: "string", title: "Option prefix", "x-widget": "text" },
          choice: {
            type: "string",
            title: "Choice",
            "x-widget": "select",
            "x-options-source": "choices",
            "x-depends-on": ["prefix"],
          },
          autoPing: { type: "boolean", title: "Emit one ping" },
        },
        required: ["name", "token"],
      },
      triggers: [{ id: "demo.ping", name: "Ping" }],
      actions: [
        {
          id: "demo.produce",
          name: "Produce",
          schema: {
            type: "object",
            properties: {
              text: { type: "string", title: "Text" },
              count: { type: "integer", title: "Count" },
            },
          },
        },
        {
          id: "demo.consume",
          name: "Consume",
          schema: {
            type: "object",
            properties: {
              message: { type: "string", title: "Message" },
              item: { type: "object", title: "Item" },
            },
          },
        },
      ],
      quickActions: [
        {
          id: "demo.quick_note",
          name: "Add note",
          schema: {
            type: "object",
            properties: { note: { type: "string", title: "Note" } },
            required: ["note"],
          },
          requires: ["demo.item"],
        },
      ],
    },
    {
      id: "mattermost",
      protocolVersion: 1,
      hostVersion: "^0.1",
      type: null,
      name: "Mattermost",
      configSchema: {
        type: "object",
        additionalProperties: false,
        properties: {
          baseUrl: { type: "string", title: "Base URL", format: "uri" },
          authMode: {
            type: "string",
            enum: ["pat", "password"],
            title: "Auth mode",
          },
          token: {
            type: "string",
            minLength: 1,
            title: "Personal access token",
            "x-widget": "secret",
          },
          loginId: { type: "string", minLength: 1, title: "Login ID" },
          password: {
            type: "string",
            minLength: 1,
            title: "Password",
            "x-widget": "secret",
          },
        },
        required: ["baseUrl", "authMode"],
        oneOf: [
          {
            properties: { authMode: { const: "pat" } },
            required: ["token"],
            not: { anyOf: [{ required: ["loginId"] }, { required: ["password"] }] },
          },
          {
            properties: { authMode: { const: "password" } },
            required: ["loginId", "password"],
            not: { required: ["token"] },
          },
        ],
      },
      triggers: [],
      actions: [],
      quickActions: [],
    },
  ];

  const pluginStates: PluginState[] = [
    { pluginId: "demo", status: "ready", lastError: null },
    { pluginId: "mattermost", status: "ready", lastError: null },
  ];

  const installations: PluginInstallation[] = [
    { pluginId: "demo", pendingRemoval: false, restartRequired: false },
    { pluginId: "mattermost", pendingRemoval: false, restartRequired: false },
  ];

  const instances: Instance[] = [
    {
      id: "inst-demo",
      pluginId: "demo",
      name: "Local Demo",
      config: { name: "alpha", token: null, prefix: "X-", autoPing: false },
      enabled: true,
      timeoutSeconds: 60,
    },
  ];

  const instanceStates: InstanceState[] = [
    {
      instanceId: "inst-demo",
      status: "running",
      lastError: null,
      listenerHealth: "healthy",
    },
  ];

  const workflows: Workflow[] = [
    {
      id: "wf-1",
      name: "Triage Pipeline",
      enabled: true,
      trigger: { instanceId: "inst-demo", triggerId: "demo.ping" },
      steps: [
        {
          id: "produce",
          instanceId: "inst-demo",
          actionId: "demo.produce",
          params: { text: "Seed {{ trigger.title }}", count: 1 },
          executionMode: "auto",
        },
        {
          id: "review",
          instanceId: "inst-demo",
          actionId: "demo.consume",
          params: { message: "Ready" },
          executionMode: "manual",
        },
      ],
    },
  ];

  const runs: Run[] = [
    {
      id: "run-wait-123456",
      workflow: workflows[0],
      trigger: { title: "Bug #42" },
      status: "waiting_approval",
      cursor: 1,
      approveAll: false,
      resolvedConfig: { message: "Draft message" },
      steps: [
        {
          executionId: "exec-1",
          id: "produce",
          status: "completed",
          error: null,
          resolvedConfig: { text: "Seed Bug #42", count: 1 },
          output: { produced: true },
        },
      ],
      artifacts: [{ kind: "demo.item", data: { id: 42 } }],
      logs: ["demo.produce started", "producing item", "completed"],
      quickActions: [],
      error: null,
      createdAt: 1700000002000,
    },
    {
      id: "run-done-789012",
      workflow: workflows[0],
      trigger: { title: "Done item" },
      status: "completed",
      cursor: 2,
      approveAll: false,
      resolvedConfig: null,
      steps: [
        {
          executionId: "exec-2",
          id: "produce",
          status: "completed",
          error: null,
          resolvedConfig: {},
          output: { ok: true },
        },
        {
          executionId: "exec-3",
          id: "review",
          status: "completed",
          error: null,
          resolvedConfig: {},
          output: { ok: true },
        },
      ],
      artifacts: [],
      logs: ["finished"],
      quickActions: [],
      error: null,
      createdAt: 1700000001000,
    },
  ];

  return {
    plugins,
    pluginStates,
    installations,
    instances,
    instanceStates,
    workflows,
    runs,
  };
}

function aiFixtures() {
  const data = fixtures();
  data.plugins.push({
    id: "ai",
    protocolVersion: 1,
    hostVersion: "^0.1",
    type: "ai",
    name: "AI",
    configSchema: {
      type: "object",
      properties: {
        tool: { type: "string", title: "Tool", enum: ["claude-code", "codex", "opencode"] },
        path: { type: "string", title: "Executable path", minLength: 1 },
      },
      required: ["tool", "path"],
    },
    triggers: [],
    actions: [
      {
        id: "ai.prompt",
        name: "Prompt local model",
        schema: {
          type: "object",
          additionalProperties: false,
          properties: {
            model: {
              type: "string",
              title: "Model",
              minLength: 1,
              maxLength: 512,
              "x-widget": "select",
              "x-options-source": "models",
              "x-depends-on": ["workspaceDir"],
            },
            workspaceDir: {
              type: "string",
              title: "Workspace directory",
              minLength: 1,
            },
            prompt: {
              type: "string",
              title: "Prompt",
              minLength: 1,
              maxLength: 65536,
            },
          },
          required: ["prompt"],
        },
      },
    ],
    quickActions: [],
  });
  data.pluginStates.push({ pluginId: "ai", status: "ready", lastError: null });
  data.instances.push({
    id: "inst-ai",
    pluginId: "ai",
    name: "AI Local",
    config: { tool: "claude-code", path: "/usr/local/bin/claude" },
    enabled: true,
  });
  data.instanceStates.push({
    instanceId: "inst-ai",
    status: "running",
    lastError: null,
  });
  return data;
}

function makeNetwork(data: ReturnType<typeof fixtures>) {
  const captured: { method: string; url: string; body: string | null; headers: Record<string, string> }[] = [];
  const record = (req: StubRequest) => {
    captured.push({
      method: req.method,
      url: req.url,
      body: req.body ?? null,
      headers: req.headers,
    });
  };
  const base = "http://127.0.0.1:3000";
  const settings: DaemonSettings = {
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
  return {
    captured,
    routes: {
      [VERSION_URL]: () => ({ body: { version: "0.1.0", compatible: true } }),
      [`GET ${base}/api/config`]: () => ({ body: settings }),
      [`GET ${base}/api/auth/status`]: () => ({
        body: { authRequired: false, authenticated: true },
      }),
      [`GET ${base}/api/plugins`]: () => ({ body: data.plugins }),
      [`GET ${base}/api/plugin-states`]: () => ({ body: data.pluginStates }),
      [`GET ${base}/api/plugin-installations`]: () => ({ body: data.installations }),
      [`POST ${base}/api/plugin-installations/upload`]: (req: StubRequest) => {
        record(req);
        const created: PluginInstallation = {
          pluginId: "custom-plugin",
          pendingRemoval: false,
          restartRequired: true,
        };
        data.installations.push(created);
        return { status: 201, body: created };
      },
      [`DELETE ${base}/api/plugin-installations/mattermost`]: (req: StubRequest) => {
        record(req);
        const updated: PluginInstallation = {
          pluginId: "mattermost",
          pendingRemoval: true,
          restartRequired: true,
        };
        data.installations = data.installations.map((i) =>
          i.pluginId === "mattermost" ? updated : i,
        );
        return { body: updated };
      },
      [`GET ${base}/api/instances`]: () => ({ body: data.instances }),
      [`GET ${base}/api/instance-states`]: () => ({ body: data.instanceStates }),
      [`POST ${base}/api/instances`]: (req: StubRequest) => {
        record(req);
        const body = JSON.parse(req.body ?? "{}") as Instance;
        const created: Instance = { ...body, id: "inst-new" };
        data.instances.push(created);
        data.instanceStates.push({
          instanceId: created.id,
          status: created.enabled ? "running" : "stopped",
          lastError: null,
        });
        return { body: created };
      },
      [`PUT ${base}/api/instances/inst-demo`]: (req: StubRequest) => {
        record(req);
        const body = JSON.parse(req.body ?? "{}") as Instance;
        data.instances = data.instances.map((i) =>
          i.id === "inst-demo" ? { ...body, id: "inst-demo" } : i,
        );
        return { body: { ...body, id: "inst-demo" } };
      },
      [`POST ${base}/api/instances/inst-demo/toggle`]: (req: StubRequest) => {
        record(req);
        data.instances = data.instances.map((i) =>
          i.id === "inst-demo" ? { ...i, enabled: !i.enabled } : i,
        );
        return { body: data.instances[0] };
      },
      [`POST ${base}/api/instances/inst-demo/options`]: (req: StubRequest) => {
        record(req);
        const parsed = JSON.parse(req.body ?? "{}") as {
          formState?: { prefix?: string };
        };
        const prefix = parsed.formState?.prefix ?? "";
        return { body: [{ label: `${prefix}alpha`, value: "alpha" }] };
      },
      [`GET ${base}/api/workflows`]: () => ({ body: data.workflows }),
      [`PUT ${base}/api/workflows/wf-1`]: (req: StubRequest) => {
        record(req);
        const body = JSON.parse(req.body ?? "{}") as Workflow;
        data.workflows = [{ ...body, id: "wf-1" }];
        return { body: data.workflows[0] };
      },
      [`POST ${base}/api/workflows/wf-1/run`]: (req: StubRequest) => {
        record(req);
        const created: Run = {
          ...data.runs[0],
          id: "run-new-999999",
          trigger: JSON.parse(req.body ?? "{}"),
          createdAt: 1700000003000,
        };
        data.runs = [created, ...data.runs];
        return { body: created };
      },
      [`GET ${base}/api/runs`]: () => ({ body: data.runs }),
      [`GET ${base}/api/runs/*`]: (req: StubRequest) => {
        const id = req.url.split("/").pop() ?? "";
        const found = data.runs.find((r) => r.id === id) ?? data.runs[0];
        return { body: found };
      },
      [`PATCH ${base}/api/runs/run-wait-123456/draft`]: (req: StubRequest) => {
        record(req);
        const body = JSON.parse(req.body ?? "{}") as { resolvedConfig: unknown };
        data.runs[0] = { ...data.runs[0], resolvedConfig: body.resolvedConfig };
        return { body: data.runs[0] };
      },
      [`POST ${base}/api/runs/run-wait-123456/resume`]: (req: StubRequest) => {
        record(req);
        data.runs[0] = { ...data.runs[0], status: "completed", cursor: 2 };
        return { body: data.runs[0] };
      },
      [`POST ${base}/api/runs/run-wait-123456/quick-actions/demo.quick_note`]: (
        req: StubRequest,
      ) => {
        record(req);
        data.runs[0] = {
          ...data.runs[0],
          quickActions: [
            {
              executionId: "qa-1",
              status: "completed",
              instanceId: "inst-demo",
              actionId: "demo.quick_note",
              params: JSON.parse(req.body ?? "{}"),
              result: { output: { saved: true }, artifacts: [] },
              error: null,
            },
          ],
        };
        return { body: data.runs[0] };
      },
      [`POST ${base}/api/runs/run-done-789012/archive`]: (req: StubRequest) => {
        record(req);
        data.runs[1] = { ...data.runs[1], status: "archived" };
        return { body: data.runs[1] };
      },
    },
  };
}

test("loads Dashboard TODO screen and navigates across all 5 workspaces", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.waitFor("Dashboard — TODO");
  await app.press("label:Workflows");
  await app.waitFor("Triage Pipeline");
  await app.press("label:Runs");
  await app.waitFor("Approval required: review");
  await app.press("label:Instances");
  await app.waitFor("Local Demo");
  await app.press("label:Plugins");
  await app.waitFor("Mattermost");
  await app.keyboard.press("mod+1");
  await app.waitFor("Dashboard — TODO");
});

test("edits workflow by adding a step, saving, and running", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Workflows");
  await app.waitFor("Triage Pipeline");
  await app.press("Add step");
  await app.waitFor("label:Step 3 ID");
  await app.press("Save workflow");
  await app.waitUntil(() =>
    net.captured.some((r) => r.method === "PUT" && r.url.endsWith("/api/workflows/wf-1")),
  );
  const putReq = net.captured.find((r) => r.method === "PUT")!;
  const saved = JSON.parse(putReq.body ?? "{}") as Workflow;
  expect(saved.steps.length).toBe(3);

  await app.press("Run");
  await app.waitFor("Start run");
  await app.press("Start run");
  await app.waitUntil(() =>
    net.captured.some((r) => r.method === "POST" && r.url.endsWith("/api/workflows/wf-1/run")),
  );
  await app.waitFor("run-new-999999");
});

test("handles run approval draft, resume, quick action, and archive", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Runs");
  await app.waitFor("Approval required: review");
  await app.press("Save draft");
  await app.waitUntil(() =>
    net.captured.some((r) => r.method === "PATCH" && r.url.includes("/draft")),
  );
  await app.press("Approve step");
  await app.waitUntil(() =>
    net.captured.some((r) => r.method === "POST" && r.url.includes("/resume")),
  );

  await app.press("Quick Actions");
  await app.waitFor("Add note");
  await app.press("Configure");
  await app.type("label:Note", "Ship it");
  await app.press("Run quick action");
  await app.waitUntil(() =>
    net.captured.some((r) => r.url.includes("/quick-actions/demo.quick_note")),
  );

  await app.press("label:Triage Pipeline run-done");
  await app.waitFor("Archive");
  await app.press("Archive");
  await app.waitUntil(() =>
    net.captured.some((r) => r.url.endsWith("/api/runs/run-done-789012/archive")),
  );
});

test("preserves redacted secrets and handles dynamic options and toggle", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Instances");
  await app.waitFor("Local Demo");
  await app.waitUntil(() =>
    net.captured.some((r) => r.url.endsWith("/api/instances/inst-demo/options")),
  );
  await app.press("Save changes");
  await app.waitUntil(() =>
    net.captured.some((r) => r.method === "PUT" && r.url.endsWith("/api/instances/inst-demo")),
  );
  const putReq = net.captured.find((r) => r.method === "PUT")!;
  const body = JSON.parse(putReq.body ?? "{}") as Instance;
  expect(body.config.token).toBeNull();

  await app.press("label:Enable Local Demo");
  await app.waitUntil(() =>
    net.captured.some((r) => r.url.endsWith("/api/instances/inst-demo/toggle")),
  );
});

test("uploads plugin package and marks unused plugin for removal", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Plugins");
  await app.waitFor("Demo");
  expect(app.enabled("Uninstall")).toBe(false);

  app.onPick(() => [
    {
      name: "custom-plugin.tar.gz",
      type: "application/gzip",
      data: new Uint8Array([0x1f, 0x8b, 0x08]),
    },
  ]);
  await app.press("Install plugin…");
  await app.waitUntil(() =>
    net.captured.some((r) => r.url.endsWith("/api/plugin-installations/upload")),
  );
  await app.waitFor("Restart relayd to apply pending package changes: custom-plugin (install).");

  await app.press("label:Mattermost");
  await app.waitFor("Uninstall");
  expect(app.enabled("Uninstall")).toBe(true);
  app.onDialog(() => "Uninstall");
  await app.press("Uninstall");
  await app.waitUntil(() =>
    net.captured.some((r) => r.method === "DELETE" && r.url.endsWith("/api/plugin-installations/mattermost")),
  );
});

test("Plugins View instances filters the Instances workspace", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Plugins");
  await app.waitFor("Demo");
  await app.press("label:Mattermost");
  await app.press("View instances");
  await app.waitFor("No matching instances.");
  expect(app.shows("Local Demo")).toBe(false);
});

test("Plugins New instance preselects the chosen plugin", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Plugins");
  await app.waitFor("Demo");
  await app.press("label:Mattermost");
  await app.press("New instance");
  await app.waitFor("Create instance");
  await app.waitFor("Base URL");
});

test("New Workflow while already on Workflows opens a blank editor", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Workflows");
  await app.waitFor("Triage Pipeline");
  expect(app.value("label:Workflow name")).toBe("Triage Pipeline");
  await app.keyboard.press("mod+n");
  await app.waitFor("Cancel");
  expect(app.value("label:Workflow name")).toBe("");
});

test("AI prompt typing does not re-request dynamic model options until workspaceDir changes", async () => {
  const base = "http://127.0.0.1:3000";
  const optionsUrl = `${base}/api/instances/inst-ai/options`;
  const net = makeNetwork(aiFixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [`POST ${optionsUrl}`]: (req: StubRequest) => {
        const parsed = JSON.parse(req.body ?? "{}") as {
          formState?: { workspaceDir?: string };
        };
        return {
          body:
            parsed.formState?.workspaceDir === "/work/relay"
              ? [{ label: "Relay model", value: "relay-model" }]
              : [{ label: "Default model", value: "default-model" }],
        };
      },
    },
  });
  const optionRequests = () =>
    app.requests().filter((r) => r.url === optionsUrl);

  await app.press("label:Workflows");
  await app.waitFor("Triage Pipeline");
  await app.press("New workflow");
  await app.waitFor("Cancel");
  await app.press("Add step");
  await app.waitFor("label:Step 1 ID");
  await app.press("label:Step 1 instance");
  await app.press("AI Local (AI)");
  await app.press("label:Step 1 action");
  await app.press("Prompt local model (ai.prompt)");
  await app.waitFor("label:Prompt");
  await app.waitUntil(() => optionRequests().length > 0);
  await app.waitFor("Select model");

  const settled = optionRequests().length;
  await app.type("label:Prompt", "Explain the wire contract");
  expect(app.value("label:Prompt")).toBe("Explain the wire contract");
  expect(optionRequests().length).toBe(settled);

  await app.press("label:Model");
  await app.press("Default model");
  expect(optionRequests().length).toBe(settled);

  await app.paste("label:Workspace directory", { text: "/work/relay" });
  await app.waitUntil(() => optionRequests().length === settled + 1);
  await app.press("label:Model");
  await app.press("Relay model");
  expect(app.shows("Relay model")).toBe(true);
});

test("Settings is a sidebar page with appearance and connection controls", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.waitFor("Dashboard — TODO");
  await app.press("label:Settings");
  await app.waitFor("Appearance");
  await app.waitFor("Dashboard — TODO", { state: "gone" });
  expect(app.shows("id:network-port")).toBe(true);
  expect(app.shows("label:Sign out")).toBe(false);
  expect(app.shows("Open gallery")).toBe(false);

  await app.press("label:Light appearance");
  await app.waitUntil(() => app.storage()["relay.appearance"] === "light");

  await app.press("label:Workflows");
  await app.waitFor("Triage Pipeline");
  await app.waitFor("Appearance", { state: "gone" });
  await app.press("label:Settings");
  await app.waitFor("Appearance");
  await app.waitFor("Triage Pipeline", { state: "gone" });
});

test("Settings shortcut and connection footer open the same Settings page", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.waitFor("Dashboard — TODO");
  await app.keyboard.press("mod+,");
  await app.waitFor("Appearance");
  await app.waitFor("Dashboard — TODO", { state: "gone" });

  await app.press("label:Workflows");
  await app.waitFor("Triage Pipeline");
  await app.press("label:Connection settings");
  await app.waitFor("Appearance");
  await app.waitFor("Triage Pipeline", { state: "gone" });
});

test("Settings offline reconnect recovers without leaving the port recovery pending", async () => {
  const net = makeNetwork(fixtures());
  let slow = false;
  let offline = true;
  const base = "http://127.0.0.1:3000";
  const pluginsRoute = net.routes[`GET ${base}/api/plugins`];
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    network: {
      ...net.routes,
      [VERSION_URL]: () =>
        offline
          ? { status: 500, body: "offline" }
          : { body: { version: "0.1.0", compatible: true } },
      [`GET ${base}/api/plugins`]: () => ({
        ...pluginsRoute(),
        delay: slow ? 3000 : 0,
      }),
    },
  });

  await app.waitFor("Dashboard — TODO");
  await app.press("label:Settings");
  await app.waitFor("id:reconnect-port");

  slow = true;
  offline = false;
  await app.press("id:reconnect");
  // Manual clock keeps the 3000 ms refresh pending while SettingsPage unmounts.
  await app.press("label:Workflows");
  await app.waitFor("Triage Pipeline");

  await app.clock?.runFor(4000);
  expect(app.storage()["relay.serverUrl"]).toBe(base);
  expect(app.shows("Something went wrong")).toBe(false);

  await app.press("label:Settings");
  await app.waitFor("id:network-port");
  expect(app.value("id:network-port")).toBe("3000");
});

test("incompatible relayd replaces the shell with an upgrade screen", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [VERSION_URL]: () => ({ body: { version: "0.0.9", compatible: false } }),
    },
  });

  await app.waitFor("Incompatible relayd version");
  expect(app.shows("Retry")).toBe(true);
  expect(app.texts()).toContain("0.0.9");
  expect(app.texts()).toContain(appConfig.relaydVersion);
  await app.waitFor("Dashboard — TODO", { state: "gone" });
});

test("Retry on the upgrade screen rechecks compatibility and restores the shell", async () => {
  const net = makeNetwork(fixtures());
  let compatible = false;
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [VERSION_URL]: () => ({
        body: { version: compatible ? "0.1.0" : "0.0.9", compatible },
      }),
    },
  });

  await app.waitFor("Incompatible relayd version");
  compatible = true;
  await app.press("Retry");
  await app.waitFor("Dashboard — TODO");
  await app.waitFor("Incompatible relayd version", { state: "gone" });
});

const EXISTING_ERROR = "text:/Cannot reach relayd|Something went wrong/";

test("legacy relayd 404 with a working plugins API shows the upgrade screen", async () => {
  const net = makeNetwork(fixtures());
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [VERSION_URL]: () => ({ status: 404 }),
    },
  });

  await app.waitFor("Incompatible relayd version");
  expect(app.shows(EXISTING_ERROR)).toBe(false);
});

test("indeterminate version failure falls back to the existing connection error", async () => {
  const net = makeNetwork(fixtures());
  const base = "http://127.0.0.1:3000";
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [VERSION_URL]: () => ({ status: 500 }),
      [`GET ${base}/api/plugins`]: () => ({ error: "offline" }),
    },
  });

  await app.waitFor(EXISTING_ERROR);
  expect(app.shows("Incompatible relayd version")).toBe(false);
});

test("recovers automatically when relayd starts after a failed version check", async () => {
  const net = makeNetwork(fixtures());
  let available = false;
  const offline = "text:/Cannot reach relayd/";
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    network: {
      ...net.routes,
      [VERSION_URL]: () =>
        available
          ? { body: { version: "0.1.0", compatible: true } }
          : { error: "connection refused" },
    },
  });

  await app.waitFor(offline);
  expect(app.shows("Retry")).toBe(true);
  expect(app.shows("Incompatible relayd version")).toBe(false);
  available = true;
  await app.clock?.runFor(2000);
  await app.waitFor("text:/^Connected$/");
  await app.waitFor(offline, { state: "gone" });
});

function rerunButtons(node: AccessibilityNode | null): AccessibilityNode[] {
  if (!node) return [];
  const found: AccessibilityNode[] = [];
  const walk = (current: AccessibilityNode) => {
    if (current.label === "Rerun" || (current.role === "button" && current.name === "Rerun")) {
      found.push(current);
      return;
    }
    for (const child of current.children) walk(child);
  };
  walk(node);
  return found;
}

function failedRunFixture(): Run {
  return {
    id: "run-failed-345678",
    workflow: fixtures().workflows[0],
    trigger: { title: "Broken item" },
    status: "failed",
    cursor: 1,
    approveAll: true,
    resolvedConfig: { message: "Retry message" },
    steps: [
      {
        executionId: "exec-fail-1",
        id: "produce",
        status: "completed",
        error: null,
        resolvedConfig: { text: "Seed Broken item", count: 1 },
        output: { produced: true },
      },
      {
        executionId: "exec-fail-2",
        id: "review",
        status: "failed",
        error: "instance disabled",
        resolvedConfig: { message: "Retry message" },
        output: null,
      },
    ],
    artifacts: [],
    logs: ["demo.produce started", "demo.consume failed"],
    quickActions: [],
    error: "instance disabled",
    createdAt: 1700000000500,
  };
}

test("Rerun control appears only on the failed step row and posts its stepId", async () => {
  const data = fixtures();
  const failedRun = failedRunFixture();
  data.runs.push(failedRun);
  const net = makeNetwork(data);
  const rerunUrl = "POST http://127.0.0.1:3000/api/runs/run-failed-345678/rerun";
  const updated: Run = {
    ...failedRun,
    status: "waiting_approval",
    approveAll: false,
    error: null,
    steps: [failedRun.steps[0]],
  };
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [rerunUrl]: () => ({ body: updated }),
    },
  });

  await app.press("label:Runs");
  await app.waitFor("Approval required: review");
  expect(rerunButtons(app.accessibility())).toHaveLength(0);

  await app.press("label:Triage Pipeline run-fail");
  await app.waitFor("Run failed");
  const buttons = rerunButtons(app.accessibility());
  expect(buttons).toHaveLength(1);
  expect(buttons[0].name).toBe("Rerun");

  const rerunLayout = app.layout("Rerun");
  const reviewRow = app.layout("label:Toggle step review details");
  const produceRow = app.layout("label:Toggle step produce details");
  expect(rerunLayout).not.toBeNull();
  expect(reviewRow).not.toBeNull();
  expect(produceRow).not.toBeNull();
  expect(rerunLayout!.y).toBeGreaterThanOrEqual(reviewRow!.y - 2);
  expect(rerunLayout!.y).toBeLessThan(reviewRow!.y + reviewRow!.height);
  expect(rerunLayout!.y).toBeGreaterThan(produceRow!.y + produceRow!.height);

  app.onDialog(() => "Cancel");
  await app.press("Rerun");
  expect(app.dialogs()).toHaveLength(1);
  expect(app.dialogs()[0].title).toBe("Rerun this step?");
  expect(app.dialogs()[0].buttons).toEqual(["Cancel", "Rerun step"]);
  expect(app.requests().some((r) => r.url.endsWith("/rerun"))).toBe(false);

  app.onDialog(() => "Rerun step");
  await app.press("Rerun");
  await app.waitUntil(() =>
    app.requests().some(
      (r) => r.method === "POST" && r.url.endsWith("/api/runs/run-failed-345678/rerun"),
    ),
  );
  const rerun = app.requests().find(
    (r) => r.method === "POST" && r.url.endsWith("/api/runs/run-failed-345678/rerun"),
  )!;
  expect(JSON.parse(rerun.body ?? "{}")).toEqual({ stepId: "review" });
  await app.waitFor("Approval required: review");
  expect(rerunButtons(app.accessibility())).toHaveLength(0);
  await app.press("label:Toggle step review details");
  await app.waitFor("Resolved config");
  expect(app.texts()).toContain(JSON.stringify(failedRun.resolvedConfig, null, 2));
});

test("a rerun failure is reported after returning to the same run", async () => {
  const data = fixtures();
  data.runs.push(failedRunFixture());
  const net = makeNetwork(data);
  const rerunUrl = "POST http://127.0.0.1:3000/api/runs/run-failed-345678/rerun";
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    network: {
      ...net.routes,
      [rerunUrl]: () => ({ status: 500, delay: 2000, body: { error: "injected" } }),
    },
  });

  await app.press("label:Runs");
  await app.waitFor("label:Triage Pipeline run-fail");
  await app.press("label:Triage Pipeline run-fail");
  await app.waitFor("Rerun");
  app.onDialog(() => "Rerun step");
  await app.press("Rerun");
  expect(app.requests().some((r) => r.url.endsWith("/rerun"))).toBe(true);
  await app.press("label:Workflows");
  await app.waitFor("Triage Pipeline");
  await app.press("label:Runs");
  await app.waitFor("Rerunning…");
  await app.clock?.runFor(2000);
  await app.waitFor("Could not rerun step");
});

test("Unknown rerun warns and sends acknowledgeUnknown only after confirmation", async () => {
  const data = fixtures();
  const base = failedRunFixture();
  const unknownRun: Run = {
    ...base,
    status: "unknown",
    error: "execution outcome unknown",
    steps: [base.steps[0], { ...base.steps[1], status: "unknown" }],
  };
  data.runs.push(unknownRun);
  const net = makeNetwork(data);
  const rerunUrl = "POST http://127.0.0.1:3000/api/runs/run-failed-345678/rerun";
  const updated: Run = {
    ...unknownRun,
    status: "waiting_approval",
    approveAll: false,
    error: null,
    steps: [base.steps[0]],
  };
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [rerunUrl]: () => ({ body: updated }),
    },
  });

  await app.press("label:Runs");
  await app.waitFor("label:Triage Pipeline run-fail");
  await app.press("label:Triage Pipeline run-fail");
  await app.waitFor("Execution outcome unknown");
  expect(rerunButtons(app.accessibility())).toHaveLength(1);

  app.onDialog(() => "Cancel");
  await app.press("Rerun");
  expect(app.dialogs()[0].title).toBe("Rerun this step?");
  expect(app.dialogs()[0].message).toContain("may have already taken effect");
  expect(app.requests().some((r) => r.url.endsWith("/rerun"))).toBe(false);

  app.onDialog(() => "Rerun step");
  await app.press("Rerun");
  await app.waitUntil(() =>
    app.requests().some((r) => r.url.endsWith("/api/runs/run-failed-345678/rerun")),
  );
  const rerun = app.requests().find((r) => r.url.endsWith("/api/runs/run-failed-345678/rerun"))!;
  expect(JSON.parse(rerun.body ?? "{}")).toEqual({
    stepId: "review",
    acknowledgeUnknown: true,
    expectedExecutionId: "exec-fail-2",
  });
});

test("Runs list sorts newest createdAt first regardless of status", async () => {
  const data = fixtures();
  const baseRun = data.runs[0];
  const doneRun = data.runs[1];
  data.runs = [
    { ...baseRun, id: "run-mid-wait", status: "waiting_approval", createdAt: 2000 },
    { ...baseRun, id: "run-old-fail", status: "failed", createdAt: 1000 },
    { ...doneRun, id: "run-new-done", status: "completed", createdAt: 3000 },
  ];
  const net = makeNetwork(data);
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Runs");
  await app.waitFor("label:Triage Pipeline run-new-");
  await app.waitFor("label:Triage Pipeline run-mid-");
  await app.waitFor("label:Triage Pipeline run-old-");

  const newest = app.layout("label:Triage Pipeline run-new-");
  const middle = app.layout("label:Triage Pipeline run-mid-");
  const oldest = app.layout("label:Triage Pipeline run-old-");
  expect(newest).not.toBeNull();
  expect(middle).not.toBeNull();
  expect(oldest).not.toBeNull();
  expect(newest!.y).toBeLessThan(middle!.y);
  expect(middle!.y).toBeLessThan(oldest!.y);
  expect(app.texts()).toContain("run-new-done");
});
