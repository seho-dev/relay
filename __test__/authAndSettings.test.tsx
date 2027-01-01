import { expect, open, test, type StubRequest } from "nsh/test";
import appConfig from "../relay.config.json";
import type { DaemonSettings, DaemonSettingsPatch, Instance, PluginManifest, Workflow } from "../src/api/types";

const BASE = "http://127.0.0.1:3000";
const VERSION_PATH = `/api/version?requirement=${encodeURIComponent(appConfig.relaydVersion)}`;
const VERSION_URL = `${BASE}${VERSION_PATH}`;

function makeDaemon(options?: {
  authRequired?: boolean;
  password?: string;
  initialSettings?: Partial<DaemonSettings>;
  platform?: "macos" | "web";
  failSettingsGet?: boolean;
  settingsGetBody?: unknown;
  base?: string;
  logoutFailure?: boolean;
  localOffline?: boolean;
  version?: string;
  compatible?: boolean;
}) {
  const base = options?.base ?? BASE;
  const password = options?.password ?? "secret-pass";
  const webPlatform = options?.platform === "web";
  let authRequired = options?.authRequired ?? false;
  let logoutFailure = options?.logoutFailure ?? false;
  let validToken: string | null = null;
  let loggedOut = false;
  const writes: { method: string; url: string; body: unknown }[] = [];
  const wsUrls: string[] = [];

  let settings: DaemonSettings = {
    proxy: { url: null, plugins: {}, urlManagedByEnv: false },
    network: {
      allowLan: false,
      port: 3000,
      effectiveListen: "127.0.0.1:3000",
      managedByEnv: false,
      requiresAuth: false,
    },
    auth: {
      hasPassword: authRequired,
      authRequired,
      managedByEnv: false,
    },
    web: {
      enabled: false,
      effectiveEnabled: false,
      dirReady: true,
      managedByEnv: false,
    },
    ...options?.initialSettings,
  };

  const authorized = (req: StubRequest, required: boolean) => {
    if (!required) return true;
    if (webPlatform) return Boolean(validToken);
    const header = req.headers["authorization"] ?? req.headers["Authorization"];
    return Boolean(validToken && header === `Bearer ${validToken}`);
  };

  const buildRoutes = (origin: string, required: () => boolean) => {
    const check = (req: StubRequest) => authorized(req, required());
    const protectedRoute = (body: unknown) => (req: StubRequest) => {
      if (!check(req)) return { status: 401, body: "Unauthorized" };
      return { body };
    };
    return {
      [`GET ${origin}/api/auth/status`]: (req: StubRequest) => ({
        body: {
          authRequired: required(),
          authenticated: check(req),
        },
      }),
      [`POST ${origin}/api/auth/session`]: (req: StubRequest) => {
        const body = JSON.parse(req.body ?? "{}") as { password?: string };
        writes.push({ method: "POST", url: `${origin}/api/auth/session`, body });
        if (body.password !== password) {
          return { status: 401, body: "Invalid password" };
        }
        validToken = "v1.tok-123";
        return {
          body: {
            authRequired: true,
            authenticated: true,
            token: validToken,
            expiresAt: 1900000000,
          },
        };
      },
      [`POST ${origin}/api/auth/logout`]: () => {
        if (logoutFailure) {
          return { status: 500, body: "Could not confirm durable sign-out; retry" };
        }
        loggedOut = true;
        validToken = null;
        return { body: { ok: true } };
      },
      [`POST ${origin}/api/ws-ticket`]: (req: StubRequest) => {
        if (!check(req)) return { status: 401, body: "Unauthorized" };
        return { body: { ticket: "ticket-abc" } };
      },
      [`GET ${origin}/api/plugins`]: protectedRoute([]),
      [`GET ${origin}/api/plugin-states`]: protectedRoute([]),
      [`GET ${origin}/api/plugin-installations`]: protectedRoute([]),
      [`GET ${origin}/api/instances`]: protectedRoute([]),
      [`GET ${origin}/api/instance-states`]: protectedRoute([]),
      [`GET ${origin}/api/runs`]: protectedRoute([]),
      [`GET ${origin}/api/config`]: (req: StubRequest) => {
        if (options?.failSettingsGet) {
          return { status: 500, body: "Settings unavailable" };
        }
        if (options?.settingsGetBody !== undefined) {
          return { status: 200, body: options.settingsGetBody };
        }
        if (!check(req)) return { status: 401, body: "Unauthorized" };
        return { body: settings };
      },
      [`PATCH ${origin}/api/config`]: (req: StubRequest) => {
        if (!check(req)) return { status: 401, body: "Unauthorized" };
        const patch = JSON.parse(req.body ?? "{}") as DaemonSettingsPatch;
        writes.push({ method: "PATCH", url: `${origin}/api/config`, body: patch });
        settings = {
          proxy: {
            url:
              patch.proxy && "url" in patch.proxy
                ? (patch.proxy.url ?? null)
                : settings.proxy.url,
            plugins: {
              ...settings.proxy.plugins,
              ...(patch.proxy?.plugins ?? {}),
            },
            urlManagedByEnv: settings.proxy.urlManagedByEnv,
          },
          network: {
            ...settings.network,
            ...(patch.network?.allowLan !== undefined
              ? { allowLan: patch.network.allowLan }
              : {}),
            ...(patch.network?.port !== undefined
              ? { port: patch.network.port }
              : {}),
          },
          auth: {
            ...settings.auth,
            ...(patch.auth && "password" in patch.auth
              ? { hasPassword: patch.auth.password !== null }
              : {}),
          },
          web: {
            ...settings.web,
            ...(patch.web?.enabled !== undefined
              ? { enabled: patch.web.enabled }
              : {}),
          },
        };
        return { body: settings };
      },
    };
  };

  const versionBody = () => ({
    body: {
      version: options?.version ?? "0.1.0",
      compatible: options?.compatible ?? true,
    },
  });

  return {
    writes,
    wsUrls,
    didLogout: () => loggedOut,
    setLogoutFailure: (failing: boolean) => {
      logoutFailure = failing;
    },
    setAuthRequired: (required: boolean) => {
      authRequired = required;
      if (required) validToken = null;
      settings = {
        ...settings,
        auth: { ...settings.auth, hasPassword: required, authRequired: required },
      };
    },
    revokeToken: () => {
      validToken = null;
    },
    routes: {
      [`GET ${BASE}/__ws-open*`]: (req: StubRequest) => {
        wsUrls.push(decodeURIComponent(req.url.split("url=")[1] ?? ""));
        return { body: {} };
      },
      [VERSION_URL]: () =>
        options?.localOffline
          ? { status: 500, body: "boot daemon offline" }
          : versionBody(),
      ...(!options?.localOffline && base === BASE
        ? buildRoutes(BASE, () => authRequired)
        : {}),
      ...(base === BASE
        ? {}
        : {
            [`GET ${base}${VERSION_PATH}`]: versionBody,
            ...buildRoutes(base, () => authRequired),
            ...(options?.localOffline ? {} : buildRoutes(BASE, () => false)),
          }),
    },
  };
}

test("AuthGatePage unlocks protected daemon and stores token", async () => {
  const net = makeDaemon({ authRequired: true, password: "correct-password" });
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.waitFor("Unlock Relay");
  await app.type("id:auth-password", "wrong-password");
  await app.press("id:auth-unlock");
  await app.waitFor("Incorrect password. Try again.");

  await app.clear("id:auth-password");
  await app.type("id:auth-password", "correct-password");
  await app.press("id:auth-unlock");
  await app.waitFor("Dashboard — TODO");
  await app.waitUntil(() => net.wsUrls.length >= 1);
  expect(net.wsUrls[0]).toBe("ws://127.0.0.1:3000/ws?ticket=ticket-abc");
  expect(Object.keys(app.storage()).length).toBeGreaterThan(0);
  expect(app.shows("label:Sign out")).toBe(false);
});

test("WS close code 4001 locks the app without reconnecting", async () => {
  const net = makeDaemon({ authRequired: true, password: "correct-password" });
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    network: net.routes,
  });

  await app.waitFor("Unlock Relay");
  await app.type("id:auth-password", "correct-password");
  await app.press("id:auth-unlock");
  await app.waitFor("Dashboard — TODO");
  await app.waitUntil(() => net.wsUrls.length === 1);

  net.revokeToken();
  await app.host.send("ws-test", { action: "close", code: 4001 });
  await app.waitFor("Unlock Relay");
  await app.clock?.runFor(6000);
  expect(net.wsUrls.length).toBe(1);
});

test("SettingsPage enforces password for LAN access, toggles Web UI, and respects env overrides", async () => {
  const net = makeDaemon({ authRequired: false });
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Settings");
  await app.waitFor("id:allow-lan-switch");
  expect(app.shows("label:Sign out")).toBe(false);

  // Enabling LAN without password reports an error toast only after submit.
  await app.press("id:allow-lan-switch");
  expect(app.shows("label:Dismiss notification")).toBe(false);
  await app.press("id:save-access");
  await app.waitFor("label:Dismiss notification");
  await app.press("label:Dismiss notification");
  await app.waitFor("label:Dismiss notification", { state: "gone" });
  expect(
    app.texts().some((text) =>
      text.includes("Set an access password before enabling LAN access."),
    ),
  ).toBe(false);
  expect(net.writes).toEqual([]);

  // Port, LAN and password save sends one atomic patch.
  await app.clear("id:network-port");
  await app.type("id:network-port", "4100");
  await app.type("id:access-password", "my-new-password");
  await app.press("id:save-access");
  await app.waitFor("Access settings saved. Restart relayd to apply changes.");
  await app.waitFor("id:reconnect-port");
  expect(app.value("id:reconnect-port")).toBe("4100");

  // Toggling Web UI sends web.enabled patch.
  await app.press("id:web-enabled-switch");
  await app.waitFor("Web setting saved. Restart relayd to apply changes.");

  // Disabling LAN with a password set must not offer clearing it.
  await app.press("id:allow-lan-switch");
  expect(app.shows("Clear password")).toBe(false);
  expect(app.shows("Disable LAN and clear password")).toBe(false);

  expect(net.writes).toHaveLength(2);
  expect(net.writes[0].body).toMatchObject({
    network: { port: 4100, allowLan: true },
    auth: { password: "my-new-password" },
  });
  expect(net.writes[1].body).toEqual({ web: { enabled: true } });

  // Verify env-managed settings render Managed by env badges.
  const envNet = makeDaemon({
    authRequired: true,
    initialSettings: {
      network: {
        allowLan: true,
        port: 4000,
        effectiveListen: "0.0.0.0:4000",
        managedByEnv: true,
        requiresAuth: true,
      },
      auth: { hasPassword: true, authRequired: true, managedByEnv: true },
      web: {
        enabled: true,
        effectiveEnabled: true,
        dirReady: true,
        managedByEnv: true,
      },
    },
  });
  const envApp = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: envNet.routes,
  });
  await envApp.waitFor("Unlock Relay");
  await envApp.type("id:auth-password", "secret-pass");
  await envApp.press("id:auth-unlock");
  await envApp.waitFor("Dashboard — TODO");
  await envApp.press("label:Settings");
  await envApp.waitFor("Managed by env");
  expect(envApp.enabled("id:network-port")).toBe(false);
  expect(envApp.shows("Clear password")).toBe(false);
  expect(envApp.shows("label:Sign out")).toBe(false);
});

test("SettingsPage keeps automatic settings load errors silent", async () => {
  const net = makeDaemon({ failSettingsGet: true });
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Settings");
  await app.waitFor("Relayd settings are unavailable.");
  expect(app.shows("label:Dismiss notification")).toBe(false);
  expect(
    app.texts().some((text) =>
      /Could not load relayd settings|Could not confirm the settings save/.test(text),
    ),
  ).toBe(false);
});

test("SettingsPage rejects partial settings payload without toast or fabricated controls", async () => {
  const net = makeDaemon({
    settingsGetBody: { proxy: { url: null, plugins: {} } },
  });
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Settings");
  await app.waitFor("Relayd settings are unavailable.");
  expect(app.shows("label:Dismiss notification")).toBe(false);
  expect(app.shows("id:network-port")).toBe(false);
  expect(app.shows("id:proxy-address")).toBe(false);
});

test("SettingsPage recovers offline connection by port without a full URL editor", async () => {
  const net = makeDaemon();
  const alt = "http://127.0.0.1:3999";
  const fingerprint = "alt-daemon-refused-9931";
  let bootOffline = true;
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [VERSION_URL]: () =>
        bootOffline
          ? { status: 500, body: "boot daemon offline" }
          : { body: { version: "0.1.0", compatible: true } },
      [`GET ${alt}${VERSION_PATH}`]: () => ({
        status: 500,
        body: fingerprint,
      }),
    },
  });

  await app.press("label:Settings");
  await app.waitFor("id:reconnect-port");
  expect(app.shows("Use local server")).toBe(false);
  expect(app.shows("label:Dismiss notification")).toBe(false);
  expect(app.shows("label:Relay daemon URL")).toBe(false);
  expect(app.shows("Save and reconnect")).toBe(false);

  await app.clear("id:reconnect-port");
  await app.type("id:reconnect-port", "3999");
  await app.press("id:reconnect");
  await app.waitFor(fingerprint);
  await app.press("label:Dismiss notification");
  await app.waitFor("label:Dismiss notification", { state: "gone" });
  expect(app.shows("role:alert")).toBe(false);
  expect(app.shows(fingerprint)).toBe(false);

  bootOffline = false;
  await app.clear("id:reconnect-port");
  await app.type("id:reconnect-port", "3000");
  await app.press("id:reconnect");
  await app.waitFor("text:/HTTP connected/");
  expect(app.storage()["relay.serverUrl"]).toBe(BASE);
});

test("SettingsPage recovers a dead remote host with Use local server", async () => {
  const net = makeDaemon();
  const dead = "http://192.168.1.50:4100";
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    storage: { "relay.serverUrl": dead },
    network: net.routes,
  });

  await app.press("label:Settings");
  await app.waitFor("id:reconnect-port");
  await app.clear("id:reconnect-port");
  await app.type("id:reconnect-port", "3000");
  await app.press("Use local server");
  await app.waitFor("text:/HTTP connected/");
  expect(app.storage()["relay.serverUrl"]).toBe(BASE);
  expect(app.shows("Use local server")).toBe(false);
});

test("SettingsPage rejects out-of-range ports with a toast and no writes", async () => {
  const net = makeDaemon();
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Settings");
  await app.waitFor("id:network-port");
  for (const port of ["0", "65536"]) {
    await app.clear("id:network-port");
    await app.type("id:network-port", port);
    await app.press("id:save-access");
    await app.waitFor("label:Dismiss notification");
    await app.press("label:Dismiss notification");
    await app.waitFor("label:Dismiss notification", { state: "gone" });
  }
  expect(net.writes).toEqual([]);
});

test("SettingsPage reconnect draft follows the next saved network port", async () => {
  const net = makeDaemon();
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.press("label:Settings");
  await app.waitFor("id:network-port");
  await app.clear("id:network-port");
  await app.type("id:network-port", "4100");
  await app.type("id:access-password", "my-new-password");
  await app.press("id:save-access");
  await app.waitFor("Access settings saved. Restart relayd to apply changes.");
  await app.waitFor("id:reconnect-port");
  expect(app.value("id:reconnect-port")).toBe("4100");

  await app.clear("id:reconnect-port");
  await app.type("id:reconnect-port", "3999");
  await app.clear("id:network-port");
  await app.type("id:network-port", "4200");
  await app.press("id:save-access");
  await app.waitFor("Access settings saved. Restart relayd to apply changes.");
  expect(app.value("id:reconnect-port")).toBe("4200");
  expect(net.writes.map((write) => write.body)).toEqual([
    { network: { port: 4100 }, auth: { password: "my-new-password" } },
    { network: { port: 4200 } },
  ]);
});

const ALT_BASE = "http://127.0.0.1:4100";

test("legacy raw auth token is rejected and cleared from storage", async () => {
  const net = makeDaemon({
    authRequired: true,
    password: "correct-password",
  });
  const seeded = { "relay.serverUrl": BASE, "relay.authToken": "v1.tok-123" };
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    storage: seeded,
    network: net.routes,
  });

  await app.waitFor("Unlock Relay");
  await app.waitUntil(() => app.storage()["relay.authToken"] === undefined);
  expect(net.wsUrls).toEqual([]);
  expect(app.storage()).not.toEqual(seeded);
});

test("non-default server login persists across two reloads", async () => {
  const net = makeDaemon({
    base: ALT_BASE,
    authRequired: true,
    password: "alt-password",
  });
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    storage: { "relay.serverUrl": ALT_BASE },
    network: net.routes,
  });

  await app.waitFor("Unlock Relay");
  await app.type("id:auth-password", "alt-password");
  await app.press("id:auth-unlock");
  await app.waitFor("Dashboard — TODO");
  expect(app.requests().map((request) => request.url)).toContain(
    "http://127.0.0.1:3000/__ws-open?url=ws%3A%2F%2F127.0.0.1%3A4100%2Fws%3Fticket%3Dticket-abc",
  );
  const persisted = app.storage();
  expect(persisted["relay.serverUrl"]).toBe(ALT_BASE);

  for (let reload = 0; reload < 2; reload++) {
    const restored = await open("./fixtures/wsApp.tsx", {
      platform: "macos",
      width: 1280,
      height: 820,
      storage: persisted,
      network: net.routes,
    });
    await restored.waitFor("Dashboard — TODO");
    expect(restored.shows("Unlock Relay")).toBe(false);
    expect(restored.storage()["relay.serverUrl"]).toBe(ALT_BASE);
    expect(net.wsUrls).toContain("ws://127.0.0.1:4100/ws?ticket=ticket-abc");
    expect(
      net.writes.filter(
        (write) =>
          write.method === "POST" && write.url.endsWith("/api/auth/session"),
      ),
    ).toHaveLength(1);
  }
});

test("old-origin domain rows are cleared on server switch and failed new-server load", async () => {
  const oldPlugin: PluginManifest = {
    id: "old-origin-plugin",
    protocolVersion: 1,
    hostVersion: "^0.1",
    type: null,
    name: "OLD-ORIGIN-ONLY",
    configSchema: { type: "object", properties: {} },
    triggers: [],
    actions: [],
    quickActions: [],
  };
  const oldInstance: Instance = {
    id: "old-origin-instance",
    pluginId: oldPlugin.id,
    name: "OLD-ORIGIN-INSTANCE",
    config: {},
    enabled: true,
  };
  const net = makeDaemon({
    base: ALT_BASE,
    authRequired: true,
    password: "alt-password",
  });
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [`GET ${BASE}/api/plugins`]: () => ({ body: [oldPlugin] }),
      [`GET ${BASE}/api/instances`]: () => ({ body: [oldInstance] }),
      [`GET ${ALT_BASE}/api/plugins`]: () => ({ status: 500, body: "new origin offline" }),
      [`GET ${ALT_BASE}/api/instances`]: () => ({ status: 500, body: "new origin offline" }),
    },
  });

  await app.waitFor("Dashboard — TODO");
  await app.press("label:Plugins");
  await app.waitFor("OLD-ORIGIN-ONLY");
  await app.press("label:Instances");
  await app.waitFor("OLD-ORIGIN-INSTANCE");

  await app.host.send("ws-test", { action: "close", code: 4001 });
  await app.waitFor("Unlock Relay");
  await app.clear("id:auth-server-url");
  await app.type("id:auth-server-url", ALT_BASE);
  await app.press("Connect to server");
  await app.waitFor(`Server: ${ALT_BASE}`);
  expect(app.shows("OLD-ORIGIN-ONLY")).toBe(false);
  expect(app.shows("OLD-ORIGIN-INSTANCE")).toBe(false);

  await app.type("id:auth-password", "alt-password");
  await app.press("id:auth-unlock");
  await app.press("label:Dashboard");
  await app.waitFor("Dashboard — TODO");
  await app.press("label:Plugins");
  await app.waitFor("text:/Cannot reach relayd/");
  expect(app.shows("OLD-ORIGIN-ONLY")).toBe(false);
  expect(app.shows("OLD-ORIGIN-INSTANCE")).toBe(false);
});

test("workflow optional parameter survives auth unlock before delayed plugin catalog", async () => {
  const plugin: PluginManifest = {
    id: "demo",
    protocolVersion: 1,
    hostVersion: "^0.1",
    type: null,
    name: "Demo",
    configSchema: { type: "object", properties: {} },
    triggers: [],
    actions: [
      {
        id: "demo.note",
        name: "Add note",
        schema: {
          type: "object",
          properties: { note: { type: "string", title: "Note" } },
        },
      },
    ],
    quickActions: [],
  };
  const instance: Instance = {
    id: "inst-demo",
    pluginId: "demo",
    name: "Local Demo",
    config: {},
    enabled: true,
  };
  const workflow: Workflow = {
    id: "wf-1",
    name: "Param Workflow",
    enabled: true,
    trigger: null,
    steps: [
      {
        id: "note",
        instanceId: "inst-demo",
        actionId: "demo.note",
        params: { note: "keep-me" },
        executionMode: "auto",
      },
    ],
  };
  let delayedCatalog = false;
  const saved: Workflow[] = [];
  const net = makeDaemon({ authRequired: true });
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    network: {
      ...net.routes,
      [`GET ${BASE}/api/plugins`]: () => ({
        body: [plugin],
        delay: delayedCatalog ? 3000 : 0,
      }),
      [`GET ${BASE}/api/instances`]: () => ({
        body: [instance],
        delay: delayedCatalog ? 3000 : 0,
      }),
      [`GET ${BASE}/api/workflows`]: () => ({ body: [workflow] }),
      [`PUT ${BASE}/api/workflows/wf-1`]: (req: StubRequest) => {
        const updated = JSON.parse(req.body ?? "{}") as Workflow;
        saved.push(updated);
        return { body: updated };
      },
    },
  });

  await app.waitFor("Unlock Relay");
  await app.type("id:auth-password", "secret-pass");
  await app.press("id:auth-unlock");
  await app.waitFor("Dashboard — TODO");
  await app.press("label:Workflows");
  await app.waitFor("label:Workflow name");
  expect(app.value("label:Note")).toBe("keep-me");
  await app.waitUntil(() => net.wsUrls.length >= 1);

  net.revokeToken();
  await app.host.send("ws-test", { action: "close", code: 4001 });
  await app.waitFor("Unlock Relay");

  delayedCatalog = true;
  await app.type("id:auth-password", "secret-pass");
  await app.press("id:auth-unlock");
  // Workflow snapshot arrives while plugin and instance catalogs stay pending.
  await app.waitFor("Param Workflow");
  await app.clock?.runFor(4000);
  await app.waitFor("label:Note");

  await app.clear("label:Workflow name");
  await app.type("label:Workflow name", "Renamed Workflow");
  await app.press("Save workflow");
  await app.waitUntil(() => saved.length > 0);

  expect(saved[0]?.name).toBe("Renamed Workflow");
  expect(saved[0]?.steps[0].params).toEqual({ note: "keep-me" });
});

test("unauthenticated WS reconnect after auth enables locks to gate and unlock recovers", async () => {
  const net = makeDaemon({ authRequired: false });
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    network: net.routes,
  });

  await app.waitFor("Dashboard — TODO");
  await app.waitUntil(() => net.wsUrls.length === 1);

  net.setAuthRequired(true);
  await app.host.send("ws-test", { action: "close" });
  await app.waitFor("Unlock Relay");
  await app.clock?.runFor(6000);
  expect(net.wsUrls.length).toBe(1);

  await app.type("id:auth-password", "secret-pass");
  await app.press("id:auth-unlock");
  await app.waitFor("Dashboard — TODO");
  await app.waitUntil(() => net.wsUrls.length === 2);
  expect(net.wsUrls[1]).toBe("ws://127.0.0.1:3000/ws?ticket=ticket-abc");
  expect(app.shows("Something went wrong")).toBe(false);
});

test("env-managed listener mismatch disables saved LAN and password edits", async () => {
  const net = makeDaemon({
    authRequired: true,
    initialSettings: {
      network: {
        allowLan: false,
        port: 3000,
        effectiveListen: "0.0.0.0:4000",
        managedByEnv: true,
        requiresAuth: true,
      },
      auth: { hasPassword: true, authRequired: true, managedByEnv: true },
      web: {
        enabled: false,
        effectiveEnabled: true,
        dirReady: true,
        managedByEnv: true,
      },
    },
  });
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.waitFor("Unlock Relay");
  await app.type("id:auth-password", "secret-pass");
  await app.press("id:auth-unlock");
  await app.waitFor("Dashboard — TODO");
  await app.press("label:Settings");
  await app.waitFor("text:/Listening on 0\\.0\\.0\\.0:4000/");
  expect(app.texts().filter((text) => text === "Managed by env").length).toBeGreaterThanOrEqual(2);
  expect(app.enabled("id:network-port")).toBe(false);
  expect(app.enabled("id:allow-lan-switch")).toBe(false);
  expect(app.enabled("id:web-enabled-switch")).toBe(false);
  expect(app.enabled("id:save-access")).toBe(false);
  expect(app.shows("Clear password")).toBe(false);
  expect(net.writes.filter((write) => write.method === "PATCH")).toEqual([]);
});

test("shared settings busy state serializes saves across all sections", async () => {
  let patchCount = 0;
  const net = makeDaemon();
  const patchUrl = `PATCH ${BASE}/api/config`;
  const basePatch = (net.routes as unknown as Record<string, (req: StubRequest) => { body: DaemonSettings; status?: number }>)[patchUrl];
  const app = await open("../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    clock: {},
    network: {
      ...net.routes,
      [patchUrl]: (req: StubRequest) => {
        patchCount += 1;
        return { ...basePatch(req), delay: patchCount === 1 ? 2500 : 0 };
      },
    },
  });

  await app.press("label:Settings");
  await app.waitFor("id:access-password");
  await app.type("id:access-password", "my-new-password");
  await app.type("id:proxy-address", "http://127.0.0.1:8787");
  await app.press("id:web-enabled-switch");
  expect(patchCount).toBe(1);
  expect(app.enabled("id:save-access")).toBe(false);
  expect(app.enabled("id:save-proxy")).toBe(false);

  await app.clock?.runFor(3000);
  await app.waitFor("Web setting saved. Restart relayd to apply changes.");
  expect(patchCount).toBe(1);
  expect(app.enabled("id:save-access")).toBe(true);

  await app.press("id:save-access");
  await app.waitFor("Access settings saved. Restart relayd to apply changes.");
  expect(app.shows("Clear password")).toBe(false);
  await app.press("id:save-proxy");
  await app.waitFor("Proxy saved. Restart relayd to apply changes.");
  expect(net.writes.map((write) => write.body)).toEqual([
    { web: { enabled: true } },
    { auth: { password: "my-new-password" } },
    { proxy: { url: "http://127.0.0.1:8787" } },
  ]);
});

test("Web platform hides desktop URL and reconnect controls", async () => {
  const net = makeDaemon({ authRequired: false, platform: "web" });
  let checkedCompatibility = false;
  const app = await open("../App.tsx", {
    platform: "web",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [VERSION_URL]: () => {
        checkedCompatibility = true;
        return { body: { version: "0.1.0", compatible: true } };
      },
    },
  });

  await app.waitUntil(() => checkedCompatibility);
  await app.press("label:Settings");
  await app.waitFor("Appearance");
  expect(app.shows("Server origin")).toBe(false);
  expect(app.shows("label:Relay daemon URL")).toBe(false);
  expect(app.shows("Save and reconnect")).toBe(false);
  expect(app.shows("id:reconnect-port")).toBe(false);
  expect(app.shows("label:Sign out")).toBe(false);
  expect(app.shows("label:Change server")).toBe(false);
  expect(app.shows("id:change-server")).toBe(false);
  expect(app.shows("id:server-url")).toBe(false);
  expect(app.shows("id:connect-server")).toBe(false);
  expect(app.storage()["relay.serverUrl"]).toBeUndefined();
});

test("stale requests never send a newer session token or lock a new session", async () => {
  const app = await open("./fixtures/directRequest.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
  });
  await app.waitFor("PASS");
});

test("first launch without a local daemon reaches AuthGate from Settings Change server", async () => {
  const remote = "https://relay.example.com:8443";
  const net = makeDaemon({
    base: remote,
    localOffline: true,
    authRequired: true,
    password: "remote-pass",
  });
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: net.routes,
  });

  await app.waitFor("Dashboard — TODO");
  await app.press("label:Settings");
  await app.waitFor("id:change-server");
  await app.press("id:change-server");
  await app.waitFor("id:server-url");
  await app.clear("id:server-url");
  await app.type("id:server-url", remote);
  await app.press("id:connect-server");

  await app.waitFor("Unlock Relay");
  expect(app.texts()).toContain(`Server: ${remote}`);
  await app.type("id:auth-password", "remote-pass");
  await app.press("id:auth-unlock");
  await app.waitFor("HTTP connected · WS connected");
  await app.press("label:Dashboard");
  await app.waitFor("Dashboard — TODO");
  await app.waitUntil(() => net.wsUrls.length >= 1);
  expect(net.wsUrls[0]).toBe("wss://relay.example.com:8443/ws?ticket=ticket-abc");
  expect(app.storage()["relay.serverUrl"]).toBe(remote);
});

test("incompatible local relayd can switch to a compatible server", async () => {
  const remote = "https://relay.example.com:8443";
  const net = makeDaemon({ base: remote });
  const app = await open("./fixtures/wsApp.tsx", {
    platform: "macos",
    width: 1280,
    height: 820,
    network: {
      ...net.routes,
      [VERSION_URL]: () => ({ body: { version: "0.0.9", compatible: false } }),
    },
  });

  await app.waitFor("Incompatible relayd version");
  expect(app.texts()).toContain("0.0.9");
  await app.press("label:Change server");
  await app.waitFor("id:server-url");
  await app.clear("id:server-url");
  await app.type("id:server-url", remote);
  await app.press("label:Connect to server");

  await app.waitFor("Dashboard — TODO");
  expect(app.shows("Incompatible relayd version")).toBe(false);
  expect(app.storage()["relay.serverUrl"]).toBe(remote);
  await app.waitUntil(() => net.wsUrls.length >= 1);
  expect(net.wsUrls[0]).toBe("wss://relay.example.com:8443/ws");
});

test("Web on a newer incompatible daemon asks the user to reload a compatible bundle", async () => {
  const app = await open("../App.tsx", {
    platform: "web",
    width: 1280,
    height: 820,
    network: { [VERSION_URL]: () => ({ body: { version: "0.2.0", compatible: false } }) },
  });

  await app.waitFor("Incompatible relayd version");
  expect(app.texts()).toContain("Reload after the server operator installs a compatible Web bundle or daemon.");
  expect(app.shows("id:change-server")).toBe(false);
});
