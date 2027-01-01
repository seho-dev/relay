import { batch, cleanup, effect, Scroll, signal, Text, untracked, View } from "nsh";
import { DEFAULT_SERVER_URL, IS_WEB, RelayApiError } from "../api/http";
import type { AppearanceMode, DaemonSettings, DaemonSettingsPatch } from "../api/types";
import { changingServer, ServerAddressForm } from "../components/ServerAddressForm";
import { appearance, setAppearance } from "../store/app";
import {
  connectionStatus,
  refreshAll,
  serverUrl,
  updateServerUrl,
  wsStatus,
} from "../store/connection";
import { createDaemonSettings } from "../store/settings";
import { pushToast } from "../store/toasts";
import {
  Alert,
  AlertDescription,
  Badge,
  Button,
  Icon,
  Input,
  PageHeader,
  SectionCard,
  Separator,
  Switch,
  ToggleGroup,
  ToggleGroupItem,
  type IconName,
} from "../ui";

const APPEARANCE_OPTIONS: {
  value: AppearanceMode;
  label: string;
  icon: IconName;
}[] = [
  { value: "system", label: "System", icon: "monitor" },
  { value: "light", label: "Light", icon: "sun" },
  { value: "dark", label: "Dark", icon: "moon" },
];

type DaemonSettingsHandle = ReturnType<typeof createDaemonSettings>;
const WAITING_FOR_SAVE = "Wait for the other settings save to finish.";
const INVALID_PORT = "Enter a port from 1 to 65535.";
const reconnecting = signal(false);

function parsePort(raw: string) {
  const text = raw.trim();
  const port = Number(text);
  return /^[0-9]+$/.test(text) && port >= 1 && port <= 65535 ? port : null;
}

function daemonBind(allowLan: boolean, port: number) {
  return `${allowLan ? "0.0.0.0" : "127.0.0.1"}:${port}`;
}

function listenPort(listen: string) {
  return listen.slice(listen.lastIndexOf(":") + 1);
}

function ManagedBadge() {
  return <Badge label="Managed by env" variant="outline" />;
}

function SettingsLoadFallback(props: { daemon: DaemonSettingsHandle }) {
  const checking = signal(false);
  let disposed = false;
  cleanup(() => { disposed = true; });
  const retry = async () => {
    if (checking()) return;
    if (IS_WEB) {
      props.daemon.retry();
      return;
    }
    checking.set(true);
    try {
      // A successful refresh reloads settings; a failed connection check exposes port recovery.
      await refreshAll();
    } finally {
      if (!disposed) checking.set(false);
    }
  };
  return (
    <View class="flex-row items-center gap-3">
      <Text
        class="min-w-0 flex-1 text-xs text-muted-foreground"
        accessibilityLiveRegion="polite"
      >
        {props.daemon.unavailable()
          ? "Relayd settings are unavailable."
          : "Loading relayd settings…"}
      </Text>
      <If when={props.daemon.unavailable()}>
        <Button
          variant="outline"
          size="xs"
          label={checking() ? "Checking…" : "Retry"}
          accessibilityLabel="Retry relayd settings"
          disabled={checking()}
          class="motion-reduce:transition-none"
          onPress={() => void retry()}
        />
      </If>
    </View>
  );
}

function AccessSettingsSection(props: { daemon: DaemonSettingsHandle }) {
  const allowLanDraft = signal<{ base: string; value: boolean } | null>(null);
  const portDraft = signal<{ base: string; value: string } | null>(null);
  const passwordDraft = signal<{ base: string; value: string } | null>(null);
  const reveal = signal(false);
  const saving = signal(false);
  const busy = () => saving() || props.daemon.saving();
  const result = signal<{ base: string; message: string } | null>(null);
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const allowLanValue = (current: DaemonSettings) => {
    if (current.network.managedByEnv) {
      return current.network.requiresAuth;
    }
    const draft = allowLanDraft();
    return draft?.base === serverUrl() ? draft.value : current.network.allowLan;
  };
  const portValue = (current: DaemonSettings) => {
    if (current.network.managedByEnv) {
      return listenPort(current.network.effectiveListen);
    }
    const draft = portDraft();
    return draft?.base === serverUrl() ? draft.value : String(current.network.port);
  };
  const passwordValue = () => {
    const draft = passwordDraft();
    return draft?.base === serverUrl() ? draft.value : "";
  };
  const feedback = () => {
    const write = result();
    return write?.base === serverUrl() ? write : null;
  };
  const saveAccess = async (current: DaemonSettings) => {
    if (busy()) return;
    const base = serverUrl();
    const { network, auth } = current;
    const nextPort = network.managedByEnv
      ? network.port
      : parsePort(portValue(current));
    const nextAllowLan = allowLanValue(current);
    const nextPassword = passwordValue();
    const changingLan = !network.managedByEnv && nextAllowLan !== network.allowLan;
    const changingPassword = !auth.managedByEnv && nextPassword.length > 0;
    const errorTitle = "Could not save access settings";

    if (nextPort === null) {
      pushToast("error", errorTitle, INVALID_PORT);
      return;
    }
    const changingPort = !network.managedByEnv && nextPort !== network.port;
    if (!changingLan && !changingPort && !changingPassword) return;

    if (changingPassword && nextPassword.length < 8) {
      pushToast("error", errorTitle, "Access password must be at least 8 characters.");
      return;
    }
    if (nextAllowLan && !auth.hasPassword && !changingPassword) {
      pushToast(
        "error",
        errorTitle,
        network.managedByEnv
          ? "This listener requires an access password."
          : "Set an access password before enabling LAN access.",
      );
      return;
    }

    const patch: DaemonSettingsPatch = {};
    if (changingLan || changingPort) {
      patch.network = {
        ...(changingLan ? { allowLan: nextAllowLan } : {}),
        ...(changingPort ? { port: nextPort } : {}),
      };
    }
    if (changingPassword) patch.auth = { password: nextPassword };
    saving.set(true);
    result.set(null);
    try {
      const write = await props.daemon.save(patch);
      if (!write || disposed || serverUrl() !== base) return;
      batch(() => {
        if (write.kind === "saved") {
          allowLanDraft.set(null);
          portDraft.set(null);
          passwordDraft.set(null);
          result.set({
            base,
            message: "Access settings saved. Restart relayd to apply changes.",
          });
        } else {
          const message =
            write.error instanceof RelayApiError
              ? write.error.message
              : "Could not confirm access settings save. Check saved settings and try again.";
          pushToast("error", errorTitle, message);
        }
      });
    } finally {
      if (!disposed) saving.set(false);
    }
  };

  return (
    <View class="gap-4">
      <View class="gap-0.5">
        <Text class="text-sm font-medium text-foreground">
          Network & access
        </Text>
        <Text class="text-xs text-muted-foreground">
          Set the relayd port, LAN access, and access password.
        </Text>
      </View>

      <If when={props.daemon.current()}>
        {(current) => {
          const lanDirty = () =>
            !current().network.managedByEnv &&
            allowLanValue(current()) !== current().network.allowLan;
          const portDirty = () =>
            !current().network.managedByEnv &&
            parsePort(portValue(current())) !== current().network.port;
          const dirty = () =>
            lanDirty() ||
            portDirty() ||
            (!current().auth.managedByEnv && passwordValue().length > 0);
          const listenerStatus = () => {
            const { network } = current();
            const running = `Listening on ${network.effectiveListen}.`;
            if (network.managedByEnv) return running;
            const saved = daemonBind(network.allowLan, network.port);
            return saved === network.effectiveListen
              ? running
              : `${running} After restart: ${saved}.`;
          };
          return (
            <View class="gap-4">
              <View class="flex-row justify-between items-center gap-3">
                <View class="min-w-0 flex-1 gap-0.5">
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Text class="text-sm font-medium text-foreground">Port</Text>
                    <If when={current().network.managedByEnv}>
                      <ManagedBadge />
                    </If>
                  </View>
                  <Text class="text-xs text-muted-foreground">
                    {listenerStatus()}
                  </Text>
                </View>
                <View class="w-24 shrink-0">
                  <Input
                    testID="network-port"
                    type="tel"
                    value={portValue(current())}
                    accessibilityLabel="Port"
                    disabled={current().network.managedByEnv}
                    readonly={busy()}
                    class="font-mono tabular-nums motion-reduce:transition-none"
                    onChange={({ value }) => {
                      portDraft.set({ base: serverUrl(), value });
                      result.set(null);
                    }}
                    onSubmit={() => void saveAccess(current())}
                  />
                </View>
              </View>

              <View class="flex-row items-center justify-between gap-3">
                <View class="min-w-0 flex-1 gap-0.5">
                  <Text class="text-sm font-medium text-foreground">
                    Allow LAN access
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {current().network.managedByEnv
                      ? "Controlled by the environment."
                      : allowLanValue(current())
                        ? "Bind 0.0.0.0 for LAN access. A password is required."
                        : "Bind 127.0.0.1 for local access only."}
                  </Text>
                </View>
                <Switch
                  testID="allow-lan-switch"
                  accessibilityLabel="Allow LAN access"
                  checked={allowLanValue(current())}
                  disabled={busy() || current().network.managedByEnv}
                  class="bg-muted-foreground checked:bg-primary hover:opacity-90 active:opacity-80 motion-reduce:transition-none"
                  onCheckedChange={({ checked }) => {
                    allowLanDraft.set({ base: serverUrl(), value: checked });
                    result.set(null);
                  }}
                />
              </View>

              <View class="gap-1.5">
                <View class="flex-row flex-wrap items-center justify-between gap-2">
                  <Text class="text-xs font-medium text-foreground">
                    Access password
                  </Text>
                  <View class="flex-row items-center gap-1.5">
                    <If when={current().auth.managedByEnv}>
                      <ManagedBadge />
                    </If>
                    <If when={!current().auth.managedByEnv}>
                      <Badge
                        label={
                          current().auth.hasPassword ? "Password set" : "Not set"
                        }
                        variant={
                          current().auth.hasPassword ? "secondary" : "outline"
                        }
                      />
                    </If>
                  </View>
                </View>
                <View class="flex-row items-center gap-2">
                  <View class="flex-1 min-w-0">
                    <Input
                      testID="access-password"
                      type={reveal() ? "text" : "password"}
                      value={passwordValue()}
                      placeholder={
                        current().auth.managedByEnv
                          ? "Managed by environment variable"
                          : current().auth.hasPassword
                            ? "Enter a new password to replace"
                            : "At least 8 characters"
                      }
                      accessibilityLabel="Access password"
                      readonly={busy() || current().auth.managedByEnv}
                      class="motion-reduce:transition-none"
                      onChange={({ value }) => {
                        passwordDraft.set({ base: serverUrl(), value });
                        result.set(null);
                      }}
                      onSubmit={() => void saveAccess(current())}
                    />
                  </View>
                  <Button
                    variant="outline"
                    size="iconSm"
                    accessibilityLabel={
                      reveal() ? "Hide password" : "Show password"
                    }
                    class="shrink-0 motion-reduce:transition-none"
                    onPress={() => reveal.update((v) => !v)}
                  >
                    <Icon
                      name={reveal() ? "eye-off" : "eye"}
                      size={15}
                      color="foreground"
                    />
                  </Button>
                </View>
              </View>

              <View class="flex-row flex-wrap items-center gap-2">
                <Button
                  testID="save-access"
                  variant="default"
                  size="sm"
                  label={saving() ? "Saving…" : "Save access settings"}
                  disabled={busy() || !dirty()}
                  class="motion-reduce:transition-none active:bg-primary/80"
                  onPress={() => void saveAccess(current())}
                />
                <Text
                  class="min-w-0 flex-1 text-xs text-muted-foreground"
                  accessibilityLiveRegion="polite"
                >
                  {props.daemon.saving() && !saving()
                    ? WAITING_FOR_SAVE
                    : feedback()?.message ?? "Restart relayd after saving."}
                </Text>
              </View>
            </View>
          );
        }}
      </If>
    </View>
  );
}

function WebSettingsSection(props: { daemon: DaemonSettingsHandle }) {
  const saving = signal(false);
  const busy = () => saving() || props.daemon.saving();
  const result = signal<{ base: string; message: string } | null>(null);
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const feedback = () => {
    const write = result();
    return write?.base === serverUrl() ? write : null;
  };

  const webEnabled = (current: DaemonSettings) =>
    current.web.managedByEnv ? current.web.effectiveEnabled : current.web.enabled;
  const warnAboutExposure = (current: DaemonSettings) =>
    (current.web.effectiveEnabled && !current.auth.authRequired) ||
    (webEnabled(current) && !current.auth.hasPassword);

  const toggleWeb = async (current: DaemonSettings, enabled: boolean) => {
    if (busy() || current.web.managedByEnv || enabled === current.web.enabled) return;
    const base = serverUrl();
    saving.set(true);
    result.set(null);
    try {
      const write = await props.daemon.save({ web: { enabled } });
      if (!write || disposed || serverUrl() !== base) return;
      if (write.kind === "saved") {
        result.set({
          base,
          message: "Web setting saved. Restart relayd to apply changes.",
        });
      } else {
        pushToast(
          "error",
          "Could not save Web UI setting",
          write.error instanceof RelayApiError ? write.error.message : "Try again.",
        );
      }
    } finally {
      if (!disposed) saving.set(false);
    }
  };

  return (
    <View class="gap-3">
      <If when={props.daemon.current()}>
        {(current) => (
          <View class="gap-3">
            <View class="flex-row items-center justify-between gap-3">
              <View class="min-w-0 flex-1 gap-0.5">
                <View class="flex-row flex-wrap items-center gap-2">
                  <Text class="text-sm font-medium text-foreground">
                    Enable Web UI
                  </Text>
                  <If when={current().web.managedByEnv}>
                    <ManagedBadge />
                  </If>
                </View>
                <Text class="text-xs text-muted-foreground">
                  {!current().web.dirReady
                    ? "No Web bundle found. When enabled, relayd downloads a compatible release on startup unless a local deployment is configured."
                    : current().web.managedByEnv
                      ? "Web bundle ready."
                      : "Web bundle ready. Restart relayd after toggling."}
                </Text>
              </View>
              <Switch
                testID="web-enabled-switch"
                accessibilityLabel="Enable Web UI"
                checked={webEnabled(current())}
                disabled={busy() || current().web.managedByEnv}
                class="bg-muted-foreground checked:bg-primary hover:opacity-90 active:opacity-80 motion-reduce:transition-none"
                onCheckedChange={({ checked }) =>
                  void toggleWeb(current(), checked)
                }
              />
            </View>
            <If when={warnAboutExposure(current())}>
              <Alert variant="default" icon="triangle-alert">
                <AlertDescription description="Set an access password before exposing the Web UI over Tailscale, Cloudflare Tunnel, or a LAN." />
              </Alert>
            </If>
            <If when={busy() || feedback()}>
              <Text
                class="text-xs text-muted-foreground"
                accessibilityLiveRegion="polite"
              >
                {saving()
                  ? "Saving Web setting…"
                  : busy() ? WAITING_FOR_SAVE : feedback()?.message}
              </Text>
            </If>
          </View>
        )}
      </If>
    </View>
  );
}

function ProxySettingsSection(props: { daemon: DaemonSettingsHandle }) {
  const draft = signal<{ base: string; value: string } | null>(null);
  const savedBase = signal<string | null>(null);
  const saving = signal(false);
  const busy = () => saving() || props.daemon.saving();
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const value = (proxy: DaemonSettings["proxy"]) => {
    const edit = draft();
    return !proxy.urlManagedByEnv && edit?.base === serverUrl()
      ? edit.value
      : proxy.url ?? "";
  };
  const addressError =
    "Enter an HTTP or HTTPS address with only a host and optional port.";
  const save = async (raw: string) => {
    const address = raw.trim() || null;
    const current = props.daemon.current();
    if (
      busy() ||
      !current ||
      current.proxy.urlManagedByEnv ||
      address === current.proxy.url
    ) {
      return;
    }
    const base = serverUrl();
    if (address && !/^https?:\/\/[^/?#@\s\\]+\/?$/i.test(address)) {
      pushToast("error", "Could not save proxy address", addressError);
      return;
    }
    saving.set(true);
    savedBase.set(null);
    try {
      const write = await props.daemon.save({ proxy: { url: address } });
      if (!write || disposed || serverUrl() !== base) return;
      if (write.kind === "saved") {
        batch(() => {
          draft.set(null);
          savedBase.set(base);
        });
      } else if (props.daemon.current()?.proxy.url === address) {
        draft.set(null);
        pushToast(
          "error",
          "Could not save proxy address",
          "Save not confirmed. relayd reports the requested proxy address. Verify after restarting relayd.",
        );
      } else {
        pushToast(
          "error",
          "Could not save proxy address",
          write.error instanceof RelayApiError && write.error.status === 400
            ? addressError
            : "Save not confirmed. Try again.",
        );
      }
    } finally {
      if (!disposed) saving.set(false);
    }
  };

  return (
    <View class="gap-3">
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <View class="gap-0.5 min-w-0 flex-1">
          <Text class="text-sm font-medium text-foreground">Relay proxy</Text>
          <Text class="text-xs text-muted-foreground">
            Set the proxy for plugins that opt in. Relay does not read macOS proxy settings.
          </Text>
        </View>
        <If when={props.daemon.current()?.proxy.urlManagedByEnv}>
          <ManagedBadge />
        </If>
      </View>

      <If when={props.daemon.current()}>
        {(current) => (
          <View class="gap-3">
            <View class="gap-1.5">
              <Text class="text-xs font-medium text-foreground">
                Proxy address
              </Text>
              <Input
                testID="proxy-address"
                type="url"
                value={value(current().proxy)}
                placeholder="http://127.0.0.1:8080"
                accessibilityLabel="Proxy address"
                class="font-mono motion-reduce:transition-none"
                readonly={busy() || current().proxy.urlManagedByEnv}
                onChange={({ value }) => {
                  draft.set({ base: serverUrl(), value });
                  savedBase.set(null);
                }}
                onSubmit={({ value }) => void save(value)}
              />
              <Text class="text-xs text-muted-foreground">
                Enter an HTTP or HTTPS address, or leave blank to clear it.
              </Text>
            </View>
            <View class="flex-row items-center gap-3">
              <Button
                testID="save-proxy"
                variant="default"
                size="sm"
                label={saving() ? "Saving proxy…" : "Save proxy"}
                disabled={
                  busy() ||
                  current().proxy.urlManagedByEnv ||
                  (value(current().proxy).trim() || null) === current().proxy.url
                }
                class="motion-reduce:transition-none active:bg-primary/80"
                onPress={() => void save(value(current().proxy))}
              />
              <Text
                class="min-w-0 flex-1 text-xs text-muted-foreground"
                accessibilityLiveRegion="polite"
              >
                {props.daemon.saving() && !saving()
                  ? WAITING_FOR_SAVE
                  : savedBase() === serverUrl()
                    ? "Proxy saved. Restart relayd to apply changes."
                    : "Restart relayd after saving."}
              </Text>
            </View>
          </View>
        )}
      </If>
    </View>
  );
}

export function SettingsPage(props: {
  sidebarCollapsed: boolean;
  onExpandSidebar: () => void;
}) {
  const recovering = () => connectionStatus() === "error" || reconnecting();
  const settings = createDaemonSettings();
  const daemon = {
    ...settings,
    current: () => (!IS_WEB && recovering() ? undefined : settings.current()),
  };
  const currentPort = () => {
    const target = new URL(serverUrl());
    return target.port || (target.protocol === "https:" ? "443" : "80");
  };
  const pendingPort = () => {
    const current = settings.current();
    if (!current || current.network.managedByEnv) return null;
    const { network } = current;
    const saved = String(network.port);
    return saved !== listenPort(network.effectiveListen) && saved !== currentPort()
      ? saved
      : null;
  };
  const showReconnect = () => !IS_WEB && (recovering() || pendingPort() !== null);
  const defaultTarget = new URL(DEFAULT_SERVER_URL);
  const canUseLocal = () => {
    if (IS_WEB || connectionStatus() !== "error") return false;
    const current = new URL(serverUrl());
    return current.protocol !== defaultTarget.protocol ||
      current.hostname !== defaultTarget.hostname ||
      current.pathname !== defaultTarget.pathname;
  };
  if (!IS_WEB) {
    let socketConnected = wsStatus() === "connected";
    effect(() => {
      const connected = wsStatus() === "connected";
      const lostSocket = socketConnected && !connected;
      socketConnected = connected;
      // A restart can leave HTTP status stale while the socket retries the old port.
      if (lostSocket) {
        untracked(() => {
          if (!reconnecting() && connectionStatus() === "connected") void refreshAll();
        });
      }
    });
  }
  const reconnectDraft = signal<{
    base: string;
    pendingPort: string | null;
    value: string;
  } | null>(null);
  const reconnectPort = () => {
    const base = serverUrl();
    const pending = pendingPort();
    const draft = reconnectDraft();
    if (draft?.base === base && draft.pendingPort === pending) return draft.value;
    return pending ?? currentPort();
  };
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const reconnect = async (raw: string, useLocal = false) => {
    if (reconnecting() || changingServer() || daemon.saving() || !showReconnect()) return;
    if (useLocal && !canUseLocal()) return;
    const port = parsePort(raw);
    if (port === null) {
      pushToast("error", "Could not reconnect", INVALID_PORT);
      return;
    }
    reconnecting.set(true);
    try {
      const target = new URL(useLocal ? DEFAULT_SERVER_URL : serverUrl());
      if (target.hostname === "0.0.0.0") target.hostname = "127.0.0.1";
      target.port = String(port);
      await updateServerUrl(target.toString());
      if (!disposed) reconnectDraft.set(null);
    } catch (error) {
      pushToast(
        "error",
        "Could not reconnect",
        error instanceof Error ? error.message : String(error),
      );
    } finally {
      reconnecting.set(false);
    }
  };

  const statusBadge = () => {
    const status = connectionStatus();
    if (reconnecting() || status === "connecting") {
      return <Badge label="Connecting…" variant="outline" />;
    }
    if (status === "connected") {
      return (
        <Badge
          label={`HTTP connected · WS ${wsStatus()}`}
          variant="secondary"
        />
      );
    }
    return <Badge label="Disconnected" variant="destructive" />;
  };

  return (
    <View class="flex-1 min-h-0 bg-background">
      <PageHeader
        title="Settings"
        sidebarCollapsed={props.sidebarCollapsed}
        onExpandSidebar={props.onExpandSidebar}
      />

      <Scroll class="flex-1" contentClass="p-6">
        <View class="gap-5">
          <SectionCard
            title="General"
            description="Configure this relayd server. Environment variables override saved settings."
            headerRight={statusBadge()}
          >
            <If when={showReconnect()}>
              <View class="flex-row flex-wrap items-center gap-2">
                <View class="min-w-40 flex-1 gap-0.5">
                  <Text class="text-sm font-medium text-foreground">Connection port</Text>
                  <Text class="text-xs text-muted-foreground">
                    {pendingPort() !== null && !recovering()
                      ? "Restart relayd first, then reconnect on the saved port."
                      : "Use the port relayd is listening on. This only changes the connection on this device."}
                  </Text>
                </View>
                <View class="w-24 shrink-0">
                  <Input
                    testID="reconnect-port"
                    type="tel"
                    value={reconnectPort()}
                    readonly={reconnecting() || changingServer()}
                    accessibilityLabel="Connection port"
                    class="font-mono tabular-nums motion-reduce:transition-none"
                    onChange={({ value }) => reconnectDraft.set({
                      base: serverUrl(),
                      pendingPort: pendingPort(),
                      value,
                    })}
                    onSubmit={({ value }) => void reconnect(value)}
                  />
                </View>
                <Button
                  testID="reconnect"
                  variant="default"
                  size="sm"
                  label={reconnecting() ? "Connecting…" : "Reconnect"}
                  disabled={reconnecting() || changingServer() || daemon.saving()}
                  class="motion-reduce:transition-none active:bg-primary/80"
                  onPress={() => void reconnect(reconnectPort())}
                />
                <If when={canUseLocal()}>
                  <Button
                    testID="use-local-server"
                    variant="outline"
                    size="sm"
                    label="Use local server"
                    disabled={reconnecting() || changingServer() || daemon.saving()}
                    class="motion-reduce:transition-none"
                    onPress={() => void reconnect(reconnectPort(), true)}
                  />
                </If>
              </View>
            </If>

            <If when={!IS_WEB}>
              <ServerAddressForm disclose disabled={reconnecting() || daemon.saving()} />
              <Separator />
            </If>

            <If when={!showReconnect() && !daemon.current()}>
              <SettingsLoadFallback daemon={daemon} />
            </If>
            <AccessSettingsSection daemon={daemon} />

            <If when={daemon.current()}>
              <Separator />
            </If>
            <WebSettingsSection daemon={daemon} />

            <Separator />
            <ProxySettingsSection daemon={daemon} />
          </SectionCard>

          <SectionCard title="Appearance" description="Choose how Relay looks.">
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              value={[appearance()]}
              onValueChange={({ value }) => {
                const option = APPEARANCE_OPTIONS.find(
                  (option) => option.value === value[0],
                );
                if (option) void setAppearance(option.value);
              }}
            >
              <Each of={APPEARANCE_OPTIONS} key={(option) => option.value}>
                {(option, index) => {
                  const selected = () => appearance() === option().value;
                  // Joined items share one seam; give it to the selected item.
                  return (
                    <ToggleGroupItem
                      value={option().value}
                      accessibilityLabel={`${option().label} appearance`}
                      class={`transition-colors duration-180 motion-reduce:transition-none aria-pressed:border-l aria-pressed:border-primary aria-pressed:bg-primary/10 active:bg-muted ${
                        APPEARANCE_OPTIONS[index() + 1]?.value === appearance()
                          ? "border-r-0"
                          : ""
                      }`}
                    >
                      <View class="flex-row items-center gap-1.5">
                        <Icon
                          name={option().icon}
                          size={14}
                          color={selected() ? "primary" : "muted-foreground"}
                        />
                        <Text
                          class={`text-sm text-foreground ${selected() ? "font-semibold" : "font-medium"}`}
                        >
                          {option().label}
                        </Text>
                      </View>
                    </ToggleGroupItem>
                  );
                }}
              </Each>
            </ToggleGroup>
          </SectionCard>
        </View>
      </Scroll>
    </View>
  );
}
