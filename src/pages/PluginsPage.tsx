import { batch, cleanup, computed, effect, Picker, Scroll, signal, Text, untracked, View } from "nsh";
import { listPluginInstallations, uninstallPlugin, uploadPlugin } from "../api/plugins";
import { ProxySettingsStatus } from "../components/ProxySettingsStatus";
import { navigateTo, startCreateInstance } from "../store/app";
import { captureSession, isLoading, refreshAll, refreshVersion, serverUrl } from "../store/connection";
import { instances } from "../store/instances";
import {
  pluginInstallations,
  pluginMap,
  pluginStates,
  replacePluginInstallations,
  restartRequiredInstallations,
} from "../store/plugins";
import { createDaemonSettings } from "../store/settings";
import { pushToast } from "../store/toasts";
import {
  Alert,
  AlertDescription,
  AlertTitle,
  Badge,
  Button,
  confirmAction,
  EmptyState,
  Icon,
  Input,
  PageHeader,
  SectionCard,
  StatusBadge,
  Switch,
  type StatusKind,
} from "../ui";

const MAX_ARCHIVE_BYTES = 64 * 1024 * 1024;
const selectedPluginId = signal<string | null>(null);

export function PluginsPage(props: {
  sidebarCollapsed: boolean;
  onExpandSidebar: () => void;
}) {
  const query = signal("");
  const uploading = signal(false);
  const uploadError = signal<string | null>(null);
  const uninstalling = signal(false);
  let disposed = false;
  let pickingOrUploading = false;
  cleanup(() => { disposed = true; });

  const pluginViews = computed(() => {
    const manifests = pluginMap();
    const states = new Map(pluginStates().map((state) => [state.pluginId, state] as const));
    const installations = new Map(pluginInstallations().map((item) => [item.pluginId, item] as const));
    const counts = new Map<string, number>();
    for (const inst of instances()) {
      counts.set(inst.pluginId, (counts.get(inst.pluginId) ?? 0) + 1);
    }
    const ids = new Set([...manifests.keys(), ...states.keys(), ...installations.keys()]);
    return [...ids].sort((a, b) => a.localeCompare(b)).map((id) => {
      const manifest = manifests.get(id) ?? null;
      return {
        id,
        name: manifest?.name || id,
        manifest,
        state: states.get(id) ?? null,
        installation: installations.get(id) ?? null,
        instanceCount: counts.get(id) ?? 0,
      };
    });
  });

  effect(() => {
    refreshVersion();
    untracked(() => {
      const list = pluginViews();
      if (!list.some((plugin) => plugin.id === selectedPluginId())) {
        selectedPluginId.set(list[0]?.id ?? null);
      }
    });
  });

  const filteredPlugins = computed(() => {
    const q = query().trim().toLowerCase();
    const views = pluginViews();
    if (!q) return views;
    return views.filter(
      (p) =>
        p.name.toLowerCase().includes(q) || p.id.toLowerCase().includes(q),
    );
  });

  const currentPlugin = computed(() => {
    const id = selectedPluginId();
    if (!id) return null;
    return pluginViews().find((p) => p.id === id) ?? null;
  });

  const daemon = createDaemonSettings();
  const proxy = () => daemon.current()?.proxy;
  const proxySaving = signal<string | null>(null);
  const proxyBusy = () => proxySaving() !== null || daemon.saving();
  const proxyLoadError = () => daemon.unconfirmed()
    ? "Could not confirm the proxy save. Retry to check the saved settings."
    : daemon.unavailable()
      ? "Could not load proxy settings. Check the relayd connection and try again."
      : null;
  const proxyResult = signal<{ base: string; id: string; checked: boolean; saved: boolean } | null>(null);
  const currentProxyResult = () => {
    const feedback = proxyResult();
    return feedback?.base === serverUrl() && feedback.id === currentPlugin()?.id ? feedback : null;
  };

  const savePluginProxy = async (id: string, checked: boolean) => {
    if (proxyBusy() || !proxy() || currentPlugin()?.id !== id) return;
    const base = serverUrl();
    proxySaving.set(id);
    proxyResult.set(null);
    try {
      const write = await daemon.save({ proxy: { plugins: { [id]: checked } } });
      if (write && !disposed && serverUrl() === base) {
        proxyResult.set({ base, id, checked, saved: write.kind === "saved" });
      }
    } finally {
      if (!disposed) proxySaving.set(null);
    }
  };

  const restartList = computed(() =>
    restartRequiredInstallations().map((i) =>
      i.pendingRemoval ? `${i.pluginId} (remove)` : `${i.pluginId} (install)`,
    ),
  );

  const handleInstall = async () => {
    if (pickingOrUploading) return;
    pickingOrUploading = true;
    const { base, isCurrent } = captureSession();
    const selection = selectedPluginId();
    uploadError.set(null);
    try {
      const picked = await Picker.pickFiles({
        multiple: false,
        filters: [
          { name: "Relay Plugin Package", extensions: ["gz", "tgz"] },
        ],
        maxSize: MAX_ARCHIVE_BYTES,
      });
      if (disposed || !isCurrent() || picked.length === 0) return;
      const entry = picked[0];
      if (entry.status === "tooLarge" || !entry.file) {
        uploadError.set("Plugin archive exceeds the 64 MiB upload limit.");
        return;
      }
      uploading.set(true);
      const bytes = await entry.file.bytes();
      if (disposed || !isCurrent()) return;
      const installation = await uploadPlugin(base, bytes);
      if (!isCurrent()) return;
      const next = await listPluginInstallations(base).catch(() => null);
      if (!isCurrent()) return;
      batch(() => {
        const list = pluginInstallations();
        replacePluginInstallations(next ?? (list.some((item) => item.pluginId === installation.pluginId)
          ? list.map((item) => item.pluginId === installation.pluginId ? installation : item)
          : [...list, installation]));
        if (!disposed && selectedPluginId() === selection) selectedPluginId.set(installation.pluginId);
      });
      pushToast("success", `Uploaded ${installation.pluginId}`, "Restart relayd to load this plugin.");
    } catch (error) {
      if (!disposed && isCurrent()) {
        uploadError.set(error instanceof Error ? error.message : String(error));
      }
    } finally {
      pickingOrUploading = false;
      if (!disposed) uploading.set(false);
    }
  };

  const handleUninstall = async () => {
    const plugin = currentPlugin();
    if (!plugin || uninstalling()) return;
    const { base, isCurrent } = captureSession();
    const confirmed = await confirmAction({
      title: `Uninstall “${plugin.name}”?`,
      description:
        "Marks this plugin directory for removal on the next relayd restart.",
      confirmLabel: "Uninstall",
      destructive: true,
    });
    if (!confirmed || disposed || uninstalling() || !isCurrent() || selectedPluginId() !== plugin.id) return;
    uninstalling.set(true);
    uploadError.set(null);
    try {
      const installation = await uninstallPlugin(base, plugin.id);
      if (!isCurrent()) return;
      const next = await listPluginInstallations(base).catch(() => null);
      if (!isCurrent()) return;
      replacePluginInstallations(next ?? pluginInstallations().map((item) => item.pluginId === plugin.id ? installation : item));
      pushToast("info", `Marked ${plugin.id} for removal`, "Restart relayd to remove this plugin.");
    } catch (error) {
      if (!disposed && isCurrent()) {
        uploadError.set(error instanceof Error ? error.message : String(error));
      }
    } finally {
      if (!disposed) uninstalling.set(false);
    }
  };

  const pluginBadgeStatus = (plugin: NonNullable<ReturnType<typeof currentPlugin>>): StatusKind => {
    if (plugin.state) return plugin.state.status;
    if (plugin.installation?.restartRequired) return "restart_required";
    return isLoading() ? "syncing" : "status_unavailable";
  };

  return (
    <View class="flex-1 min-h-0 bg-background">
      <PageHeader
        title="Plugins"
        subtitle={`${pluginViews().length} discovered`}
        sidebarCollapsed={props.sidebarCollapsed}
        onExpandSidebar={props.onExpandSidebar}
        actions={
          <View class="flex-row items-center gap-2">
            <Button
              variant="outline"
              size="sm"
              icon="refresh-cw"
              label="Refresh"
              disabled={isLoading()}
              onPress={() => void refreshAll()}
            />
            <Button
              variant="default"
              size="sm"
              icon="upload"
              label={uploading() ? "Uploading…" : "Install plugin…"}
              disabled={uploading()}
              onPress={() => void handleInstall()}
            />
          </View>
        }
      />

      <If when={restartList().length > 0}>
        <View class="shrink-0 border-b border-warning/30 bg-warning-muted/60 px-4 py-2.5 flex-row items-center gap-2.5">
          <Icon name="refresh" size={14} color="warning" />
          <Text class="text-xs text-foreground flex-1">
            {`Restart relayd to apply pending package changes: ${restartList().join(", ")}.`}
          </Text>
        </View>
      </If>

      <If when={uploadError()}>
        <View class="shrink-0 border-b border-destructive/30 bg-destructive-muted px-4 py-2.5 flex-row items-center justify-between gap-2.5">
          <View class="flex-row items-center gap-2 min-w-0 flex-1">
            <Icon name="alert-circle" size={14} color="destructive" />
            <Text class="text-xs text-destructive flex-1">
              {uploadError()}
            </Text>
          </View>
          <Button
            variant="ghost"
            size="iconXs"
            icon="x"
            accessibilityLabel="Dismiss error"
            onPress={() => uploadError.set(null)}
          />
        </View>
      </If>

      <View class="flex-1 flex-row min-h-0">
        {/* Master list */}
        <View class="w-80 shrink-0 border-r border-border bg-background">
          <View class="p-3 border-b border-border">
            <Input
              type="search"
              value={query()}
              placeholder="Search plugins…"
              accessibilityLabel="Search plugins"
              onChange={({ value }) => query.set(value)}
            />
          </View>

          <Scroll class="flex-1" contentClass="p-2 gap-1">
            <If
              when={filteredPlugins().length > 0}
              else={
                <View class="p-6 items-center">
                  <Text class="text-xs text-muted-foreground text-center">
                    No plugins found in RELAY_PLUGIN_DIR.
                  </Text>
                </View>
              }
            >
              <Each of={filteredPlugins()} key={(p) => p.id}>
                {(plugin) => {
                  const selected = () => selectedPluginId() === plugin().id;
                  return (
                    <View
                      role="button"
                      accessibilityLabel={plugin().name}
                      accessibilityState={{ selected: selected() }}
                      onPress={() => selectedPluginId.set(plugin().id)}
                      class={`rounded-md p-2.5 gap-1.5 transition-colors duration-120 active:bg-accent ${
                        selected() ? "bg-accent" : "hover:bg-muted/70"
                      }`}
                    >
                      <View class="flex-row items-center justify-between gap-2">
                        <Text
                          style={{ numberOfLines: 1 }}
                          class="text-sm font-medium text-foreground min-w-0 flex-1"
                        >
                          {plugin().name}
                        </Text>
                        <Text class="text-xs text-muted-foreground tabular-nums shrink-0">
                          {`${plugin().instanceCount} ${plugin().instanceCount === 1 ? "instance" : "instances"}`}
                        </Text>
                      </View>
                      <Text
                        style={{ numberOfLines: 1 }}
                        class="font-mono text-xs text-muted-foreground"
                      >
                        {plugin().id}
                      </Text>
                      <View class="flex-row flex-wrap items-center gap-1.5 pt-0.5">
                        <StatusBadge
                          status={pluginBadgeStatus(plugin())}
                          compact
                        />
                        <If when={plugin().installation?.pendingRemoval}>
                          <StatusBadge status="pending_removal" compact />
                        </If>
                        <If
                          when={
                            plugin().state &&
                            plugin().installation?.restartRequired &&
                            !plugin().installation?.pendingRemoval
                          }
                        >
                          <StatusBadge status="restart_required" compact />
                        </If>
                      </View>
                    </View>
                  );
                }}
              </Each>
            </If>
          </Scroll>
        </View>

        {/* Detail */}
        <If
          when={currentPlugin()}
          else={
            <EmptyState
              icon="package"
              title="No plugin selected"
              description="Select a plugin to inspect its runtime state, manifest capabilities, and package status, or install a .tar.gz package."
              actions={
                <Button
                  variant="default"
                  size="sm"
                  icon="upload"
                  label="Install plugin…"
                  onPress={() => void handleInstall()}
                />
              }
            />
          }
        >
          {(plugin) => {
            const canUninstall = () =>
              Boolean(plugin().installation) &&
              !plugin().installation?.pendingRemoval &&
              plugin().instanceCount === 0 &&
              !uninstalling();
            const canCreateInstance = () =>
              Boolean(plugin().manifest) &&
              !plugin().installation?.pendingRemoval;
            return (
              <Scroll class="flex-1" contentClass="p-6">
                <View class="max-w-3xl w-full self-center gap-5">
                  <View class="flex-row items-start justify-between gap-4">
                    <View class="gap-1.5 min-w-0 flex-1">
                      <View class="flex-row flex-wrap items-center gap-2">
                        <Text class="text-lg font-semibold text-foreground">
                          {plugin().name}
                        </Text>
                        <StatusBadge status={pluginBadgeStatus(plugin())} />
                        <If when={plugin().installation?.pendingRemoval}>
                          <StatusBadge status="pending_removal" />
                        </If>
                      </View>
                      <View class="flex-row flex-wrap items-center gap-3">
                        <Text
                          style={{ userSelect: "text" }}
                          class="font-mono text-xs text-muted-foreground"
                        >
                          {plugin().id}
                        </Text>
                        <If when={plugin().manifest}>
                          {(m) => (
                            <Text class="font-mono text-xs text-muted-foreground">
                              {`host ${m().hostVersion} · protocol v${m().protocolVersion}`}
                            </Text>
                          )}
                        </If>
                      </View>
                    </View>
                    <Button
                      variant="outline"
                      size="sm"
                      icon="trash-2"
                      label={uninstalling() ? "Removing…" : "Uninstall"}
                      disabled={!canUninstall()}
                      onPress={() => void handleUninstall()}
                    />
                  </View>

                  <If when={plugin().instanceCount > 0}>
                    <Text class="text-xs text-muted-foreground">
                      {`Delete all ${plugin().instanceCount} configured ${plugin().instanceCount === 1 ? "instance" : "instances"} before uninstalling this plugin.`}
                    </Text>
                  </If>

                  <If when={plugin().state?.lastError}>
                    <Alert variant="destructive" icon="triangle-alert">
                      <AlertTitle title="Plugin diagnostic error" />
                      <AlertDescription
                        description={plugin().state?.lastError}
                      />
                    </Alert>
                  </If>

                  <SectionCard
                    title="Relay proxy"
                    description="Applies to all instances of this plugin. Changes take effect after restarting relayd."
                  >
                    <If
                      when={proxy()}
                      else={<ProxySettingsStatus error={proxyLoadError()} onRetry={daemon.retry} />}
                    >
                      {(settings) => (
                        <View class="gap-2">
                          <View class="flex-row items-center gap-3">
                            <View class="min-w-0 flex-1 gap-0.5">
                              <Text class="text-sm font-medium text-foreground">Use Relay proxy</Text>
                              <Text class="text-xs text-muted-foreground">
                                {settings().url
                                  ? "Only traffic that honors proxy settings will use it."
                                  : "No proxy address set. Add one in Settings."}
                              </Text>
                            </View>
                            <Switch
                              testID={`plugin-proxy-${plugin().id}`}
                              accessibilityLabel="Use Relay proxy"
                              checked={settings().plugins[plugin().id] === true}
                              disabled={proxyBusy()}
                              class="bg-muted-foreground checked:bg-primary hover:opacity-90 active:opacity-80 motion-reduce:transition-none"
                              onCheckedChange={({ checked }) => void savePluginProxy(plugin().id, checked)}
                            />
                          </View>
                          <If when={proxySaving() === plugin().id || currentProxyResult()}>
                            <Text
                              class="text-xs text-muted-foreground"
                              accessibilityLiveRegion="polite"
                            >
                              {proxySaving() === plugin().id
                                ? "Saving proxy preference…"
                                : currentProxyResult()?.saved
                                  ? "Proxy preference saved. Restart relayd to apply changes."
                                  : (settings().plugins[plugin().id] === true) === currentProxyResult()?.checked
                                    ? "Save not confirmed. relayd reports the requested proxy preference. Verify after restarting relayd."
                                    : "relayd still reports the previous proxy preference. Try again."}
                            </Text>
                          </If>
                        </View>
                      )}
                    </If>
                  </SectionCard>

                  <SectionCard
                    title="Instances"
                    description={`${plugin().instanceCount} configured ${plugin().instanceCount === 1 ? "instance" : "instances"} connected to this plugin.`}
                    headerRight={
                      <View class="flex-row items-center gap-2">
                        <Button
                          variant="outline"
                          size="xs"
                          label="View instances"
                          onPress={() => navigateTo("instances", { pluginId: plugin().id })}
                        />
                        <Button
                          variant="default"
                          size="xs"
                          icon="plus"
                          label="New instance"
                          disabled={!canCreateInstance()}
                          onPress={() => startCreateInstance(plugin().id)}
                        />
                      </View>
                    }
                  >
                    <Text class="text-xs text-muted-foreground">
                      {plugin().manifest
                        ? "Manage credentials, enabled intent, and timeouts from the Instances workspace."
                        : "Manifest unavailable until relayd restarts and completes the plugin handshake."}
                    </Text>
                  </SectionCard>

                  <If when={plugin().manifest}>
                    {(manifest) => (
                      <View class="gap-4">
                        <SectionCard
                          title={`Triggers (${manifest().triggers.length})`}
                        >
                          <If
                            when={manifest().triggers.length > 0}
                            else={
                              <Text class="text-xs text-muted-foreground">
                                This plugin does not declare triggers.
                              </Text>
                            }
                          >
                            <View class="gap-2">
                              <Each
                                of={manifest().triggers}
                                key={(t) => t.id}
                              >
                                {(trig) => (
                                  <View class="flex-row items-center justify-between gap-3 rounded-md border border-border px-3 py-2">
                                    <Text class="text-sm font-medium text-foreground">
                                      {trig().name}
                                    </Text>
                                    <Text class="font-mono text-xs text-muted-foreground">
                                      {trig().id}
                                    </Text>
                                  </View>
                                )}
                              </Each>
                            </View>
                          </If>
                        </SectionCard>

                        <SectionCard
                          title={`Actions (${manifest().actions.length})`}
                        >
                          <If
                            when={manifest().actions.length > 0}
                            else={
                              <Text class="text-xs text-muted-foreground">
                                This plugin does not declare actions.
                              </Text>
                            }
                          >
                            <View class="gap-2">
                              <Each
                                of={manifest().actions}
                                key={(a) => a.id}
                              >
                                {(act) => {
                                  const paramKeys = () =>
                                    Object.keys(act().schema.properties ?? {});
                                  return (
                                    <View class="rounded-md border border-border px-3 py-2.5 gap-1.5">
                                      <View class="flex-row items-center justify-between gap-3">
                                        <Text class="text-sm font-medium text-foreground">
                                          {act().name}
                                        </Text>
                                        <Text class="font-mono text-xs text-muted-foreground">
                                          {act().id}
                                        </Text>
                                      </View>
                                      <If when={paramKeys().length > 0}>
                                        <View class="flex-row flex-wrap gap-1">
                                          <Each
                                            of={paramKeys()}
                                            key={(k) => k}
                                          >
                                            {(k) => (
                                              <Badge
                                                label={k()}
                                                variant="secondary"
                                              />
                                            )}
                                          </Each>
                                        </View>
                                      </If>
                                    </View>
                                  );
                                }}
                              </Each>
                            </View>
                          </If>
                        </SectionCard>

                        <SectionCard
                          title={`Quick actions (${manifest().quickActions.length})`}
                        >
                          <If
                            when={manifest().quickActions.length > 0}
                            else={
                              <Text class="text-xs text-muted-foreground">
                                This plugin does not declare quick actions.
                              </Text>
                            }
                          >
                            <View class="gap-2">
                              <Each
                                of={manifest().quickActions}
                                key={(q) => q.id}
                              >
                                {(qa) => (
                                  <View class="rounded-md border border-border px-3 py-2.5 gap-1.5">
                                    <View class="flex-row items-center justify-between gap-3">
                                      <Text class="text-sm font-medium text-foreground">
                                        {qa().name}
                                      </Text>
                                      <Text class="font-mono text-xs text-muted-foreground">
                                        {qa().id}
                                      </Text>
                                    </View>
                                    <If when={qa().requires.length > 0}>
                                      <View class="flex-row flex-wrap items-center gap-1.5">
                                        <Text class="text-xs text-muted-foreground">
                                          Requires:
                                        </Text>
                                        <Each
                                          of={qa().requires}
                                          key={(r) => r}
                                        >
                                          {(req) => (
                                            <Badge
                                              label={req()}
                                              variant="outline"
                                            />
                                          )}
                                        </Each>
                                      </View>
                                    </If>
                                  </View>
                                )}
                              </Each>
                            </View>
                          </If>
                        </SectionCard>
                      </View>
                    )}
                  </If>
                </View>
              </Scroll>
            );
          }}
        </If>
      </View>
    </View>
  );
}
