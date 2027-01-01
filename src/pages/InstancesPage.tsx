import { batch, cleanup, computed, effect, Scroll, signal, Text, untracked, View } from "nsh";
import { createInstance, deleteInstance, listInstanceStates, toggleInstance, updateInstance } from "../api/instances";
import {
  buildSubmissionPayload,
  initFormValues,
  validateFormValues,
} from "../api/schema";
import type { Instance } from "../api/types";
import { SchemaForm } from "../components/SchemaForm";
import { route, startCreateInstance } from "../store/app";
import { captureSession, refreshVersion, sessionVersion } from "../store/connection";
import {
  instances,
  instanceStateMap,
  replaceInstances,
  replaceInstanceStates,
} from "../store/instances";
import { pluginInstallations, pluginMap, plugins } from "../store/plugins";
import { pushToast } from "../store/toasts";
import {
  Alert,
  AlertDescription,
  AlertTitle,
  Badge,
  Button,
  confirmAction,
  EmptyState,
  Input,
  PageHeader,
  SectionCard,
  Select,
  StatusBadge,
  Switch,
  type SelectItem,
} from "../ui";

const selectedInstanceId = signal<string | null>(null);
const creatingInstance = signal(false);
const instancePluginFilter = signal("all");
const toggling = new Map<string, () => boolean>();
let reconciledVersion = -1;
let selectionSession = -1;

function selectInstance(id: string | null) {
  batch(() => {
    creatingInstance.set(false);
    selectedInstanceId.set(id);
  });
}

function cancelCreateInstance() {
  selectInstance(instances()[0]?.id ?? null);
}

async function toggleInstanceEnabled(id: string) {
  const { base, isCurrent } = captureSession();
  const key = `${base}\n${id}`;
  const previous = instances().find((inst) => inst.id === id);
  if (!previous || toggling.get(key)?.()) return;
  toggling.set(key, isCurrent);
  const optimistic = { ...previous, enabled: !previous.enabled };
  replaceInstances(instances().map((inst) => inst === previous ? optimistic : inst));
  try {
    const updated = await toggleInstance(base, id);
    if (!isCurrent()) return;
    const states = await listInstanceStates(base).catch(() => null);
    if (!isCurrent() || !instances().includes(optimistic)) return;
    batch(() => {
      replaceInstances(instances().map((inst) => inst === optimistic ? updated : inst));
      if (states) replaceInstanceStates(states);
    });
  } catch (error) {
    if (!isCurrent()) return;
    if (instances().includes(optimistic)) {
      replaceInstances(instances().map((inst) => inst === optimistic ? previous : inst));
    }
    const message = error instanceof Error && error.message ? error.message : String(error);
    pushToast("error", "Failed to toggle instance", message);
  } finally {
    if (toggling.get(key) === isCurrent) toggling.delete(key);
  }
}

export function InstancesPage(props: {
  sidebarCollapsed: boolean;
  onExpandSidebar: () => void;
}) {
  const query = signal("");
  const draftPluginId = signal("");
  const draftName = signal("");
  const draftEnabled = signal(true);
  const draftTimeout = signal("");
  const draftConfig = signal<Record<string, unknown>>({});
  const redactedSecrets = signal<Set<string>>(new Set());
  const fieldErrors = signal<Record<string, string>>({});
  const formError = signal<string | null>(null);
  const nameError = signal<string | null>(null);
  const timeoutError = signal<string | null>(null);
  const saving = signal(false);
  const loadedKey = signal("");
  let disposed = false;
  let editorVersion = 0;
  cleanup(() => { disposed = true; });

  effect(() => {
    const version = refreshVersion();
    const session = sessionVersion();
    const changedSession = selectionSession !== session;
    if (!changedSession && version === reconciledVersion) return;
    selectionSession = session;
    reconciledVersion = version;
    untracked(() => batch(() => {
      if (changedSession) {
        selectInstance(null);
        instancePluginFilter.set("all");
        query.set("");
        saving.set(false);
      }
      const list = instances();
      if (!creatingInstance() && !list.some((inst) => inst.id === selectedInstanceId())) {
        selectedInstanceId.set(list[0]?.id ?? null);
      }
    }));
  });

  effect(() => {
    const next = route();
    if (next.page !== "instances") return;
    const pluginId = next.pluginId;
    untracked(() => {
      batch(() => {
        if (pluginId) instancePluginFilter.set(pluginId);
        if (next.create) {
          creatingInstance.set(true);
          selectedInstanceId.set(pluginId ?? null);
        } else if (pluginId) {
          selectInstance(instances().find((inst) => inst.pluginId === pluginId)?.id ?? null);
        }
      });
    });
  });

  const pendingRemovalIds = computed(() => {
    const set = new Set<string>();
    for (const item of pluginInstallations()) {
      if (item.pendingRemoval) set.add(item.pluginId);
    }
    return set;
  });

  const filterPluginItems = computed<SelectItem[]>(() => [
    { value: "all", title: "All plugins" },
    ...plugins().map((p) => ({ value: p.id, title: p.name })),
  ]);

  const creatablePluginItems = computed<SelectItem[]>(() =>
    plugins()
      .filter((p) => !pendingRemovalIds().has(p.id))
      .map((p) => ({ value: p.id, title: `${p.name} (${p.id})` })),
  );

  const filteredInstances = computed(() => {
    const pf = instancePluginFilter();
    const q = query().trim().toLowerCase();
    return instances().filter((inst) => {
      if (pf !== "all" && inst.pluginId !== pf) return false;
      if (!q) return true;
      const pluginName = pluginMap().get(inst.pluginId)?.name ?? inst.pluginId;
      return (
        inst.name.toLowerCase().includes(q) ||
        pluginName.toLowerCase().includes(q) ||
        inst.id.toLowerCase().includes(q)
      );
    });
  });

  const currentInstance = computed(() => {
    if (creatingInstance()) return null;
    const id = selectedInstanceId();
    if (!id) return null;
    return instances().find((i) => i.id === id) ?? null;
  });

  const activeManifest = computed(() => {
    const pid = creatingInstance()
      ? draftPluginId()
      : currentInstance()?.pluginId ?? "";
    return pluginMap().get(pid) ?? null;
  });

  const activeRuntimeState = computed(() => {
    const inst = currentInstance();
    if (!inst) return null;
    return instanceStateMap().get(inst.id) ?? null;
  });

  const seedDraft = () => {
    if (creatingInstance()) {
      const requested = selectedInstanceId();
      const firstCreatable = creatablePluginItems()[0]?.value ?? "";
      const initialPluginId =
        requested && creatablePluginItems().some((p) => p.value === requested)
          ? requested
          : firstCreatable;
      draftPluginId.set(initialPluginId);
      draftName.set("");
      draftEnabled.set(true);
      draftTimeout.set("");
      const manifest = pluginMap().get(initialPluginId);
      const init = initFormValues(manifest?.configSchema, null, false);
      draftConfig.set(init.values);
      redactedSecrets.set(new Set());
      fieldErrors.set({});
      formError.set(null);
      nameError.set(null);
      timeoutError.set(null);
      return;
    }

    const inst = currentInstance();
    if (!inst) return;
    draftPluginId.set(inst.pluginId);
    draftName.set(inst.name);
    draftEnabled.set(inst.enabled);
    draftTimeout.set(
      inst.timeoutSeconds !== undefined && inst.timeoutSeconds !== null
        ? String(inst.timeoutSeconds)
        : "",
    );
    const manifest = pluginMap().get(inst.pluginId);
    const init = initFormValues(manifest?.configSchema, inst.config, true);
    draftConfig.set(init.values);
    redactedSecrets.set(init.redactedSecrets);
    fieldErrors.set({});
    formError.set(null);
    nameError.set(null);
    timeoutError.set(null);
  };

  effect(() => {
    const isCreate = creatingInstance();
    const key = isCreate ? `__new__:${selectedInstanceId() ?? ""}` : currentInstance()?.id ?? "";
    if (key !== loadedKey()) {
      editorVersion += 1;
      loadedKey.set(key);
      seedDraft();
    }
  });

  const changeCreatePlugin = (nextPluginId: string) => {
    draftPluginId.set(nextPluginId);
    const manifest = pluginMap().get(nextPluginId);
    const init = initFormValues(manifest?.configSchema, null, false);
    draftConfig.set(init.values);
    redactedSecrets.set(new Set());
    fieldErrors.set({});
    formError.set(null);
  };

  const handleSave = async () => {
    if (saving()) return;
    const isCreate = creatingInstance() || !currentInstance();
    const manifest = activeManifest();
    if (!draftPluginId() || !manifest) {
      formError.set("Choose a plugin for this instance.");
      return;
    }

    const trimmedName = draftName().trim();
    if (!trimmedName) {
      nameError.set("Enter an instance name.");
      return;
    }
    nameError.set(null);

    let timeoutSeconds: number | null | undefined;
    const rawTimeout = draftTimeout().trim();
    if (rawTimeout.length > 0) {
      if (!/^\d+$/.test(rawTimeout)) {
        timeoutError.set("Enter a whole number between 1 and 300.");
        return;
      }
      const parsed = Number.parseInt(rawTimeout, 10);
      if (parsed < 1 || parsed > 300) {
        timeoutError.set("Timeout must be between 1 and 300 seconds.");
        return;
      }
      timeoutSeconds = parsed;
    }
    timeoutError.set(null);

    const errs = validateFormValues(manifest.configSchema, draftConfig(), {
      isEdit: !isCreate,
      redactedSecrets: redactedSecrets(),
      allowTemplates: false,
    });
    fieldErrors.set(errs);
    if (Object.keys(errs).length > 0) {
      formError.set("Fix the highlighted configuration fields.");
      return;
    }

    const config = buildSubmissionPayload(
      manifest.configSchema,
      draftConfig(),
      {
        isEdit: !isCreate,
        redactedSecrets: redactedSecrets(),
        allowTemplates: false,
      },
    );

    const payload: Omit<Instance, "id"> & { id?: string } = {
      pluginId: draftPluginId(),
      name: trimmedName,
      config,
      enabled: draftEnabled(),
    };
    if (timeoutSeconds !== undefined) {
      payload.timeoutSeconds = timeoutSeconds;
    }
    const existing = currentInstance();
    if (!isCreate && existing) {
      payload.id = existing.id;
    }

    const { base, isCurrent: isCurrentSession } = captureSession();
    const version = editorVersion;
    const intent = route();
    const isCurrentEditor = () =>
      !disposed && version === editorVersion && route() === intent && isCurrentSession();
    saving.set(true);
    formError.set(null);
    try {
      const saved = isCreate
        ? await createInstance(base, payload)
        : await updateInstance(base, payload.id!, payload as Instance);
      if (!isCurrentSession()) return;
      const states = await listInstanceStates(base).catch(() => null);
      if (!isCurrentSession()) return;
      const keepEditing = isCurrentEditor();
      batch(() => {
        const list = instances();
        replaceInstances(list.some((inst) => inst.id === saved.id)
          ? list.map((inst) => inst.id === saved.id ? saved : inst)
          : [...list, saved]);
        if (states) replaceInstanceStates(states);
        if (keepEditing) {
          selectInstance(saved.id);
          loadedKey.set(saved.id);
        }
      });
      if (keepEditing && !disposed) seedDraft();
      pushToast("success", isCreate ? "Instance created" : "Instance saved", saved.name);
    } catch (error) {
      if (isCurrentEditor()) formError.set(error instanceof Error ? error.message : String(error));
    } finally {
      if (!disposed && isCurrentSession()) saving.set(false);
    }
  };

  const handleDelete = async () => {
    const inst = currentInstance();
    if (!inst) return;
    const { base, isCurrent: isCurrentSession } = captureSession();
    const version = editorVersion;
    const intent = route();
    const isCurrentEditor = () =>
      !disposed && version === editorVersion && route() === intent && isCurrentSession();
    const confirmed = await confirmAction({
      title: `Delete “${inst.name}”?`,
      description: "Workflows referencing this instance will fail to run until updated.",
      confirmLabel: "Delete",
      destructive: true,
    });
    if (!confirmed || !isCurrentEditor()) return;
    try {
      await deleteInstance(base, inst.id);
      if (!isCurrentSession()) return;
      const states = await listInstanceStates(base).catch(() => null);
      if (!isCurrentSession()) return;
      batch(() => {
        const next = instances().filter((item) => item.id !== inst.id);
        replaceInstances(next);
        if (states) replaceInstanceStates(states);
        if (!creatingInstance() && selectedInstanceId() === inst.id) {
          selectInstance(next[0]?.id ?? null);
        }
      });
      pushToast("info", "Instance deleted");
    } catch (error) {
      if (isCurrentEditor()) formError.set(error instanceof Error ? error.message : String(error));
    }
  };

  const showEditor = () => creatingInstance() || currentInstance() !== null;

  return (
    <View class="flex-1 min-h-0 bg-background">
      <PageHeader
        title="Instances"
        subtitle={`${instances().length} configured`}
        sidebarCollapsed={props.sidebarCollapsed}
        onExpandSidebar={props.onExpandSidebar}
        actions={
          <Button
            variant="default"
            size="sm"
            icon="plus"
            label="New instance"
            disabled={creatablePluginItems().length === 0}
            onPress={() => startCreateInstance()}
          />
        }
      />

      <View class="flex-1 flex-row min-h-0">
        {/* Master list */}
        <View class="w-80 shrink-0 border-r border-border bg-background">
          <View class="p-3 border-b border-border gap-2">
            <Input
              type="search"
              value={query()}
              placeholder="Search instances…"
              accessibilityLabel="Search instances"
              onChange={({ value }) => query.set(value)}
            />
            <Select
              items={filterPluginItems()}
              value={instancePluginFilter()}
              accessibilityLabel="Filter by plugin"
              onValueChange={({ value }) =>
                instancePluginFilter.set(value ?? "all")
              }
            />
          </View>

          <Scroll class="flex-1" contentClass="p-2 gap-1">
            <If
              when={filteredInstances().length > 0}
              else={
                <View class="p-6 items-center">
                  <Text class="text-xs text-muted-foreground text-center">
                    No matching instances.
                  </Text>
                </View>
              }
            >
              <Each of={filteredInstances()} key={(inst) => inst.id}>
                {(inst) => {
                  const selected = () =>
                    !creatingInstance() && selectedInstanceId() === inst().id;
                  const state = () => instanceStateMap().get(inst().id) ?? null;
                  const pluginName = () =>
                    pluginMap().get(inst().pluginId)?.name ?? inst().pluginId;
                  return (
                    <View
                      role="button"
                      accessibilityLabel={inst().name}
                      accessibilityState={{ selected: selected() }}
                      onPress={() => selectInstance(inst().id)}
                      class={`rounded-md p-2.5 gap-2 transition-colors duration-120 active:bg-accent ${
                        selected() ? "bg-accent" : "hover:bg-muted/70"
                      }`}
                    >
                      <View class="flex-row items-center justify-between gap-2">
                        <View class="min-w-0 flex-1">
                          <Text
                            style={{ numberOfLines: 1 }}
                            class="text-sm font-medium text-foreground"
                          >
                            {inst().name}
                          </Text>
                          <Text
                            style={{ numberOfLines: 1 }}
                            class="text-xs text-muted-foreground"
                          >
                            {pluginName()}
                          </Text>
                        </View>
                        <Switch
                          size="sm"
                          checked={inst().enabled}
                          accessibilityLabel={`Enable ${inst().name}`}
                          onCheckedChange={() =>
                            void toggleInstanceEnabled(inst().id)
                          }
                        />
                      </View>
                      <View class="flex-row flex-wrap items-center gap-1.5">
                        <StatusBadge
                          status={state()?.status ?? "stopped"}
                          compact
                        />
                        <If when={state()?.listenerHealth}>
                          {(health) => (
                            <StatusBadge status={health()} compact />
                          )}
                        </If>
                        <If when={!inst().enabled}>
                          <Badge label="Disabled intent" variant="outline" />
                        </If>
                      </View>
                      <If when={state()?.lastError}>
                        <Text
                          style={{ numberOfLines: 1 }}
                          class="text-xs text-destructive"
                        >
                          {state()?.lastError}
                        </Text>
                      </If>
                    </View>
                  );
                }}
              </Each>
            </If>
          </Scroll>
        </View>

        {/* Editor */}
        <If
          when={showEditor()}
          else={
            <EmptyState
              icon="plug"
              title="No instance selected"
              description="Configure a plugin instance to connect Relay to an external service or local agent."
              actions={
                <Button
                  variant="default"
                  size="sm"
                  icon="plus"
                  label="New instance"
                  disabled={creatablePluginItems().length === 0}
                  onPress={() => startCreateInstance()}
                />
              }
            />
          }
        >
          <View class="flex-1 min-w-0 min-h-0 bg-background">
            <View class="shrink-0 flex-row items-center justify-between gap-3 border-b border-border px-6 py-3">
              <View class="gap-0.5 min-w-0 flex-1">
                <Text class="text-sm font-semibold text-foreground">
                  {creatingInstance()
                    ? "New instance"
                    : currentInstance()?.name ?? "Instance"}
                </Text>
                <If when={!creatingInstance() && currentInstance()}>
                  <Text
                    style={{ userSelect: "text" }}
                    class="font-mono text-xs text-muted-foreground"
                  >
                    {currentInstance()?.id}
                  </Text>
                </If>
              </View>
              <View class="flex-row items-center gap-2 shrink-0">
                <If when={creatingInstance()}>
                  <Button
                    variant="ghost"
                    size="sm"
                    label="Cancel"
                    onPress={cancelCreateInstance}
                  />
                </If>
                <If when={!creatingInstance() && currentInstance()}>
                  <Button
                    variant="outline"
                    size="sm"
                    icon="trash-2"
                    label="Delete"
                    onPress={() => void handleDelete()}
                  />
                </If>
                <Button
                  variant="default"
                  size="sm"
                  label={
                    saving()
                      ? "Saving…"
                      : creatingInstance()
                        ? "Create instance"
                        : "Save changes"
                  }
                  disabled={saving()}
                  onPress={() => void handleSave()}
                />
              </View>
            </View>

            <Scroll class="flex-1" contentClass="p-6">
              <View class="max-w-2xl w-full self-center gap-5">
                <If when={formError()}>
                  <Alert variant="destructive" icon="circle-alert">
                    <AlertDescription description={formError()} />
                  </Alert>
                </If>

                <If when={!creatingInstance() && currentInstance()}>
                  <SectionCard
                    title="Runtime state"
                    description="Live status reported by relayd, kept separate from the saved enabled setting."
                  >
                    <View class="flex-row flex-wrap items-center gap-2">
                      <StatusBadge
                        status={activeRuntimeState()?.status ?? "stopped"}
                      />
                      <If when={activeRuntimeState()?.listenerHealth}>
                        {(health) => <StatusBadge status={health()} />}
                      </If>
                      <Badge
                        label={
                          currentInstance()?.enabled
                            ? "Saved: enabled"
                            : "Saved: disabled"
                        }
                        variant="outline"
                      />
                    </View>
                    <If when={activeRuntimeState()?.lastError}>
                      <Alert variant="destructive" icon="triangle-alert">
                        <AlertTitle title="Runtime error" />
                        <AlertDescription
                          description={activeRuntimeState()?.lastError}
                        />
                      </Alert>
                    </If>
                  </SectionCard>
                </If>

                <SectionCard title="General">
                  <View class="gap-3.5">
                    <View class="gap-1.5">
                      <Text class="text-xs font-medium text-foreground">
                        Plugin
                      </Text>
                      <If
                        when={creatingInstance()}
                        else={
                          <Input
                            value={
                              activeManifest()
                                ? `${activeManifest()!.name} (${activeManifest()!.id})`
                                : draftPluginId()
                            }
                            readonly
                            disabled
                            accessibilityLabel="Plugin"
                          />
                        }
                      >
                        <Select
                          items={creatablePluginItems()}
                          value={draftPluginId() || null}
                          placeholder="Select plugin"
                          accessibilityLabel="Plugin"
                          onValueChange={({ value }) =>
                            changeCreatePlugin(value ?? "")
                          }
                        />
                      </If>
                    </View>

                    <View class="gap-1.5">
                      <View class="flex-row items-center gap-1">
                        <Text class="text-xs font-medium text-foreground">
                          Instance name
                        </Text>
                        <Text class="text-xs font-medium text-destructive">
                          *
                        </Text>
                      </View>
                      <Input
                        value={draftName()}
                        placeholder="e.g. Work GitLab"
                        invalid={Boolean(nameError())}
                        accessibilityLabel="Instance name"
                        onChange={({ value }) => {
                          draftName.set(value);
                          if (nameError()) nameError.set(null);
                        }}
                      />
                      <If when={nameError()}>
                        <Text class="text-xs text-destructive">
                          {nameError()}
                        </Text>
                      </If>
                    </View>

                    <View class="flex-row items-center justify-between gap-4 pt-1">
                      <View class="gap-0.5">
                        <Text class="text-xs font-medium text-foreground">
                          Enabled
                        </Text>
                        <Text class="text-xs text-muted-foreground">
                          Persisted intent to start this instance on daemon launch.
                        </Text>
                      </View>
                      <Switch
                        checked={draftEnabled()}
                        accessibilityLabel="Instance enabled"
                        onCheckedChange={({ checked }) =>
                          draftEnabled.set(checked)
                        }
                      />
                    </View>

                    <View class="gap-1.5">
                      <Text class="text-xs font-medium text-foreground">
                        Timeout (seconds)
                      </Text>
                      <Input
                        type="number"
                        value={draftTimeout()}
                        placeholder="120 (default)"
                        invalid={Boolean(timeoutError())}
                        accessibilityLabel="Timeout in seconds"
                        class="tabular-nums"
                        onChange={({ value }) => {
                          draftTimeout.set(value);
                          if (timeoutError()) timeoutError.set(null);
                        }}
                      />
                      <If when={timeoutError()}>
                        <Text class="text-xs text-destructive">
                          {timeoutError()}
                        </Text>
                      </If>
                      <If when={!timeoutError()}>
                        <Text class="text-xs text-muted-foreground">
                          Optional 1–300 second deadline for options and execute calls.
                        </Text>
                      </If>
                    </View>
                  </View>
                </SectionCard>

                <SectionCard
                  title="Plugin configuration"
                  description="Rendered dynamically from the plugin manifest configSchema."
                >
                  <SchemaForm
                    schema={activeManifest()?.configSchema}
                    values={draftConfig()}
                    errors={fieldErrors()}
                    isEdit={!creatingInstance()}
                    redactedSecrets={redactedSecrets()}
                    allowTemplates={false}
                    optionsInstanceId={
                      !creatingInstance() ? currentInstance()?.id : undefined
                    }
                    optionsInstanceRunning={
                      !creatingInstance() &&
                      activeRuntimeState()?.status === "running"
                    }
                    onChange={(next) => {
                      draftConfig.set(next);
                      formError.set(null);
                    }}
                  />
                </SectionCard>
              </View>
            </Scroll>
          </View>
        </If>
      </View>
    </View>
  );
}
