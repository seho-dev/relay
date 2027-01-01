import { batch, cleanup, computed, effect, Scroll, signal, Text, View } from "nsh";
import { parseCondition, serializeCondition, validateCondition, type ConditionDraft } from "../api/conditions";
import {
  buildSubmissionPayload,
  initFormValues,
  validateFormValues,
} from "../api/schema";
import type {
  ActionDef,
  ExecutionMode,
  Step,
  WhenFalse,
  Workflow,
} from "../api/types";
import { createWorkflow, deleteWorkflow, listWorkflows, updateWorkflow } from "../api/workflows";
import { listVariableFields, unavailableParameterReference } from "../api/variables";
import { ConditionEditor } from "../components/ConditionEditor";
import { RunWorkflowDialog } from "../components/RunWorkflowDialog";
import { SchemaForm } from "../components/SchemaForm";
import { route, startCreateWorkflow } from "../store/app";
import { captureSession, hasLoaded, refreshVersion, sessionVersion } from "../store/connection";
import { instanceMap, instances, instanceStateMap } from "../store/instances";
import { pluginMap } from "../store/plugins";
import { pushToast } from "../store/toasts";
import {
  Alert,
  AlertDescription,
  animateNextLayout,
  Badge,
  Button,
  confirmAction,
  EmptyState,
  Icon,
  Input,
  MOTION,
  PageHeader,
  SectionCard,
  Select,
  Switch,
  type SelectItem,
} from "../ui";

interface DraftStep {
  uid: string;
  id: string;
  instanceId: string;
  actionId: string;
  executionMode: ExecutionMode;
  condition: ConditionDraft;
  whenFalse?: WhenFalse;
  paramsValues: Record<string, unknown>;
}

let uidCounter = 1;
const selectedWorkflowId = signal<string | null>(null);
const creatingWorkflow = signal(false);
const reloadList = signal(0);
let selectionSession = -1;

function selectWorkflow(id: string | null) {
  batch(() => {
    creatingWorkflow.set(false);
    selectedWorkflowId.set(id);
  });
}

function nextUid(): string {
  return `step-uid-${uidCounter++}`;
}

function actionForStep(instanceId: string, actionId: string): ActionDef | null {
  const inst = instanceMap().get(instanceId);
  if (!inst) return null;
  const manifest = pluginMap().get(inst.pluginId);
  if (!manifest) return null;
  return manifest.actions.find((a) => a.id === actionId) ?? null;
}

function workflowToDraftSteps(workflow: Workflow): DraftStep[] {
  return workflow.steps.map((step) => {
    const action = actionForStep(step.instanceId, step.actionId);
    const initialized = initFormValues(action?.schema, step.params, false);
    return {
      uid: nextUid(),
      id: step.id,
      instanceId: step.instanceId,
      actionId: step.actionId,
      executionMode: step.executionMode,
      condition: parseCondition(step.when),
      whenFalse: step.whenFalse,
      paramsValues: initialized.values,
    };
  });
}

function suggestStepId(existing: DraftStep[]): string {
  const used = new Set(existing.map((s) => s.id));
  let idx = existing.length + 1;
  while (used.has(`step_${idx}`)) {
    idx += 1;
  }
  return `step_${idx}`;
}

export function WorkflowsPage(props: {
  sidebarCollapsed: boolean;
  onExpandSidebar: () => void;
}) {
  const workflows = signal<Workflow[]>([]);
  const query = signal("");
  const draftName = signal("");
  const draftEnabled = signal(true);
  const draftHasTrigger = signal(false);
  const draftTriggerInstanceId = signal("");
  const draftTriggerId = signal("");
  const draftSteps = signal<DraftStep[]>([]);
  const stepErrors = signal<Record<string, Record<string, string>>>({});
  const showConditionErrors = signal(false);
  const formError = signal<string | null>(null);
  const nameError = signal<string | null>(null);
  const dirty = signal(false);
  const saving = signal(false);
  const loadedKey = signal("");
  const runDialogOpen = signal(false);
  let disposed = false;
  let editorVersion = 0;
  let loadedSession = -1;
  let pendingLoad: AbortController | undefined;
  cleanup(() => { disposed = true; });

  effect(() => {
    const session = sessionVersion();
    const next = route();
    batch(() => {
      if (selectionSession !== session) {
        selectionSession = session;
        selectWorkflow(null);
        query.set("");
        runDialogOpen.set(false);
        saving.set(false);
      }
      if (next.page === "workflows" && next.create) {
        creatingWorkflow.set(true);
        selectedWorkflowId.set(null);
      }
    });
  });

  effect(() => {
    const session = sessionVersion();
    const { base, isCurrent: isCurrentSession } = captureSession();
    refreshVersion();
    reloadList();
    if (session !== loadedSession) {
      loadedSession = session;
      workflows.set([]);
    }
    const controller = new AbortController();
    pendingLoad = controller;
    const isCurrent = () => !disposed && !controller.signal.aborted && isCurrentSession();
    void listWorkflows(base, controller.signal)
      .then((next) => {
        if (!isCurrent()) return;
        batch(() => {
          workflows.set(next);
          if (!creatingWorkflow() && !next.some((wf) => wf.id === selectedWorkflowId())) {
            selectedWorkflowId.set(next[0]?.id ?? null);
          }
        });
      })
      .catch((error) => {
        if (isCurrent()) {
          pushToast("error", "Could not load workflows", error instanceof Error ? error.message : String(error));
        }
      })
      .finally(() => { if (pendingLoad === controller) pendingLoad = undefined; });
    return () => controller.abort();
  });

  const refreshPendingList = () => {
    if (!disposed && !pendingLoad) return;
    pendingLoad?.abort();
    // A remounted page may have fetched before this mutation committed.
    reloadList.update((version) => version + 1);
  };

  const cancelCreateWorkflow = () => selectWorkflow(workflows()[0]?.id ?? null);

  const filteredWorkflows = computed(() => {
    const q = query().trim().toLowerCase();
    const list = workflows();
    if (!q) return list;
    return list.filter(
      (wf) =>
        wf.name.toLowerCase().includes(q) || wf.id.toLowerCase().includes(q),
    );
  });

  const currentWorkflow = computed(() => {
    // Existing drafts need the instance and plugin catalogs to seed step parameters.
    if (creatingWorkflow() || !hasLoaded()) return null;
    const id = selectedWorkflowId();
    if (!id) return null;
    return workflows().find((w) => w.id === id) ?? null;
  });

  const actionInstanceItems = computed<SelectItem[]>(() =>
    instances()
      .filter((inst) => (pluginMap().get(inst.pluginId)?.actions.length ?? 0) > 0)
      .map((inst) => ({
        value: inst.id,
        title: `${inst.name} (${pluginMap().get(inst.pluginId)?.name ?? inst.pluginId})`,
      })),
  );

  const triggerInstanceItems = computed<SelectItem[]>(() =>
    instances()
      .filter(
        (inst) => (pluginMap().get(inst.pluginId)?.triggers.length ?? 0) > 0,
      )
      .map((inst) => ({
        value: inst.id,
        title: `${inst.name} (${pluginMap().get(inst.pluginId)?.name ?? inst.pluginId})`,
      })),
  );

  const availableTriggers = computed<SelectItem[]>(() => {
    const inst = instanceMap().get(draftTriggerInstanceId());
    if (!inst) return [];
    const manifest = pluginMap().get(inst.pluginId);
    if (!manifest) return [];
    return manifest.triggers.map((t) => ({
      value: t.id,
      title: `${t.name} (${t.id})`,
    }));
  });

  const selectedTrigger = computed(() => {
    if (!draftHasTrigger()) return null;
    const instance = instanceMap().get(draftTriggerInstanceId());
    return (instance && pluginMap().get(instance.pluginId)?.triggers.find((trigger) => trigger.id === draftTriggerId())) || null;
  });

  const variablesForStep = (steps: DraftStep[], index: number) => listVariableFields(
    selectedTrigger(),
    steps.slice(0, index).map((step) => ({ id: step.id, outputSchema: actionForStep(step.instanceId, step.actionId)?.outputSchema })),
  );

  const loadFromSelection = () => {
    showConditionErrors.set(false);
    if (creatingWorkflow()) {
      draftName.set("");
      draftEnabled.set(true);
      draftHasTrigger.set(false);
      draftTriggerInstanceId.set("");
      draftTriggerId.set("");
      draftSteps.set([]);
      stepErrors.set({});
      formError.set(null);
      nameError.set(null);
      dirty.set(false);
      return;
    }
    const wf = currentWorkflow();
    if (!wf) return;
    draftName.set(wf.name);
    draftEnabled.set(wf.enabled);
    draftHasTrigger.set(Boolean(wf.trigger));
    draftTriggerInstanceId.set(wf.trigger?.instanceId ?? "");
    draftTriggerId.set(wf.trigger?.triggerId ?? "");
    draftSteps.set(workflowToDraftSteps(wf));
    stepErrors.set({});
    formError.set(null);
    nameError.set(null);
    dirty.set(false);
  };

  effect(() => {
    const isCreate = creatingWorkflow();
    const key = isCreate ? "__new__" : currentWorkflow()?.id ?? "";
    if (key !== loadedKey()) {
      editorVersion += 1;
      loadedKey.set(key);
      loadFromSelection();
    }
  });

  const markDirty = () => {
    dirty.set(true);
    formError.set(null);
  };

  const addStep = () => {
    const existing = draftSteps();
    const firstInstId = actionInstanceItems()[0]?.value ?? "";
    const inst = instanceMap().get(firstInstId);
    const firstAction = inst
      ? pluginMap().get(inst.pluginId)?.actions[0] ?? null
      : null;
    const initParams = initFormValues(firstAction?.schema, null, false);
    animateNextLayout(MOTION.base);
    draftSteps.set([
      ...existing,
      {
        uid: nextUid(),
        id: suggestStepId(existing),
        instanceId: firstInstId,
        actionId: firstAction?.id ?? "",
        executionMode: "auto",
        condition: null,
        paramsValues: initParams.values,
      },
    ]);
    markDirty();
  };

  const updateStep = (uid: string, patch: Partial<DraftStep>) => {
    draftSteps.update((list) =>
      list.map((s) => (s.uid === uid ? { ...s, ...patch } : s)),
    );
    markDirty();
  };

  const changeStepInstance = (uid: string, nextInstanceId: string) => {
    const inst = instanceMap().get(nextInstanceId);
    const firstAction = inst
      ? pluginMap().get(inst.pluginId)?.actions[0] ?? null
      : null;
    const initParams = initFormValues(firstAction?.schema, null, false);
    updateStep(uid, {
      instanceId: nextInstanceId,
      actionId: firstAction?.id ?? "",
      paramsValues: initParams.values,
    });
  };

  const changeStepAction = (
    uid: string,
    instanceId: string,
    nextActionId: string,
  ) => {
    const action = actionForStep(instanceId, nextActionId);
    const initParams = initFormValues(action?.schema, null, false);
    updateStep(uid, {
      actionId: nextActionId,
      paramsValues: initParams.values,
    });
  };

  const moveStep = (index: number, delta: number) => {
    const target = index + delta;
    const list = draftSteps();
    if (target < 0 || target >= list.length) return;
    const next = list.slice();
    const [moved] = next.splice(index, 1);
    next.splice(target, 0, moved);
    animateNextLayout(MOTION.base);
    draftSteps.set(next);
    markDirty();
  };

  const duplicateStep = (index: number) => {
    const list = draftSteps();
    const src = list[index];
    if (!src) return;
    const copy: DraftStep = {
      ...src,
      uid: nextUid(),
      id: suggestStepId(list),
      paramsValues: { ...src.paramsValues },
    };
    const next = list.slice();
    next.splice(index + 1, 0, copy);
    animateNextLayout(MOTION.base);
    draftSteps.set(next);
    markDirty();
  };

  const removeStep = (uid: string) => {
    animateNextLayout(MOTION.base);
    draftSteps.update((list) => list.filter((s) => s.uid !== uid));
    stepErrors.update((map) => {
      const next = { ...map };
      delete next[uid];
      return next;
    });
    markDirty();
  };

  const handleSave = async () => {
    if (saving()) return;
    const trimmedName = draftName().trim();
    if (!trimmedName) {
      nameError.set("Enter a workflow name.");
      formError.set("Workflow name is required.");
      return;
    }
    nameError.set(null);

    if (draftHasTrigger()) {
      if (!draftTriggerInstanceId() || !draftTriggerId()) {
        formError.set("Choose both a trigger instance and trigger event.");
        return;
      }
    }

    const steps = draftSteps();
    const seenIds = new Set<string>();
    const nextErrors: Record<string, Record<string, string>> = {};
    const builtSteps: Step[] = [];
    let hasConditionErrors = false;
    showConditionErrors.set(true);

    for (const [index, step] of steps.entries()) {
      const trimmedId = step.id.trim();
      if (!trimmedId) {
        formError.set("Every step must have a non-empty step ID.");
        return;
      }
      if (seenIds.has(trimmedId)) {
        formError.set(`Duplicate step ID “${trimmedId}”. Step IDs must be unique.`);
        return;
      }
      seenIds.add(trimmedId);

      if (!step.instanceId || !step.actionId) {
        formError.set(`Step “${trimmedId}” needs an instance and an action.`);
        return;
      }
      const action = actionForStep(step.instanceId, step.actionId);
      const fields = variablesForStep(steps, index);
      if (validateCondition(step.condition, fields)) hasConditionErrors = true;
      const schemaErrors = validateFormValues(action?.schema, step.paramsValues, {
        allowTemplates: true,
      });
      const params = buildSubmissionPayload(action?.schema, step.paramsValues, {
        allowTemplates: true,
      });
      for (const [key, value] of Object.entries(params)) {
        if (unavailableParameterReference(value, fields)) schemaErrors[key] = "A referenced step is no longer available here. Choose an earlier step.";
      }
      if (Object.keys(schemaErrors).length > 0) nextErrors[step.uid] = schemaErrors;
      const built: Step = {
        id: trimmedId,
        instanceId: step.instanceId,
        actionId: step.actionId,
        params,
        executionMode: step.executionMode,
      };
      const when = serializeCondition(step.condition);
      if (step.condition?.kind === "rules" && when === null) hasConditionErrors = true;
      if (when !== null) {
        built.when = when;
        if (step.whenFalse) built.whenFalse = step.whenFalse;
      }
      builtSteps.push(built);
    }

    stepErrors.set(nextErrors);
    if (hasConditionErrors || Object.keys(nextErrors).length > 0) {
      formError.set("Fix the highlighted step fields before saving.");
      return;
    }

    const payload: Omit<Workflow, "id"> & { id?: string } = {
      name: trimmedName,
      enabled: draftEnabled(),
      trigger: draftHasTrigger()
        ? {
            instanceId: draftTriggerInstanceId(),
            triggerId: draftTriggerId(),
          }
        : null,
      steps: builtSteps,
    };
    const existing = currentWorkflow();
    const isCreate = creatingWorkflow() || !existing;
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
        ? await createWorkflow(base, payload)
        : await updateWorkflow(base, payload.id!, payload as Workflow);
      if (!isCurrentSession()) return;
      if (!disposed) {
        const keepEditing = isCurrentEditor();
        batch(() => {
          workflows.update((list) => list.some((wf) => wf.id === saved.id)
            ? list.map((wf) => wf.id === saved.id ? saved : wf)
            : [...list, saved]);
          if (keepEditing) {
            selectWorkflow(saved.id);
            dirty.set(false);
          }
        });
      }
      refreshPendingList();
      pushToast("success", isCreate ? "Workflow created" : "Workflow saved", saved.name);
    } catch (error) {
      if (isCurrentEditor()) formError.set(error instanceof Error ? error.message : String(error));
    } finally {
      if (!disposed && isCurrentSession()) saving.set(false);
    }
  };

  const handleDelete = async () => {
    const wf = currentWorkflow();
    if (!wf) return;
    const { base, isCurrent: isCurrentSession } = captureSession();
    const version = editorVersion;
    const intent = route();
    const isCurrentEditor = () =>
      !disposed && version === editorVersion && route() === intent && isCurrentSession();
    const confirmed = await confirmAction({
      title: `Delete “${wf.name}”?`,
      description: "Existing run snapshots are kept, but this workflow definition will be removed.",
      confirmLabel: "Delete",
      destructive: true,
    });
    if (!confirmed || !isCurrentEditor()) return;
    try {
      await deleteWorkflow(base, wf.id);
      if (!isCurrentSession()) return;
      if (!disposed) {
        batch(() => {
          const next = workflows().filter((item) => item.id !== wf.id);
          workflows.set(next);
          if (!creatingWorkflow() && selectedWorkflowId() === wf.id) {
            selectWorkflow(next[0]?.id ?? null);
          }
        });
      }
      refreshPendingList();
      pushToast("info", "Workflow deleted");
    } catch (error) {
      if (isCurrentEditor()) formError.set(error instanceof Error ? error.message : String(error));
    }
  };

  const showEditor = () => creatingWorkflow() || currentWorkflow() !== null;

  return (
    <View class="flex-1 min-h-0 bg-background">
      <PageHeader
        title="Workflows"
        subtitle={`${workflows().length} total`}
        sidebarCollapsed={props.sidebarCollapsed}
        onExpandSidebar={props.onExpandSidebar}
        actions={
          <Button
            variant="default"
            size="sm"
            icon="plus"
            label="New workflow"
            onPress={startCreateWorkflow}
          />
        }
      />

      <View class="flex-1 flex-row min-h-0">
        {/* Master list */}
        <View class="w-72 shrink-0 border-r border-border bg-background">
          <View class="p-3 border-b border-border">
            <Input
              type="search"
              value={query()}
              placeholder="Search workflows…"
              accessibilityLabel="Search workflows"
              onChange={({ value }) => query.set(value)}
            />
          </View>
          <Scroll class="flex-1" contentClass="p-2 gap-1">
            <If
              when={filteredWorkflows().length > 0}
              else={
                <View class="p-6 items-center gap-2">
                  <Text class="text-xs text-muted-foreground text-center">
                    {query().trim()
                      ? "No matching workflows."
                      : "No workflows yet. Create one to define ordered steps."}
                  </Text>
                </View>
              }
            >
              <Each of={filteredWorkflows()} key={(wf) => wf.id}>
                {(wf) => {
                  const selected = () =>
                    !creatingWorkflow() && selectedWorkflowId() === wf().id;
                  return (
                    <View
                      role="button"
                      accessibilityLabel={wf().name}
                      accessibilityState={{ selected: selected() }}
                      onPress={() => selectWorkflow(wf().id)}
                      class={`rounded-md p-2.5 gap-1.5 transition-colors duration-120 active:bg-accent ${
                        selected()
                          ? "bg-accent"
                          : "hover:bg-muted/70"
                      }`}
                    >
                      <View class="flex-row items-center justify-between gap-2">
                        <View class="flex-row items-center gap-2 min-w-0 flex-1">
                          <View
                            class={`size-1.5 rounded-full shrink-0 ${
                              wf().enabled ? "bg-success" : "bg-muted-foreground/50"
                            }`}
                          />
                          <Text
                            style={{ numberOfLines: 1 }}
                            class="text-sm font-medium text-foreground min-w-0 flex-1"
                          >
                            {wf().name}
                          </Text>
                        </View>
                        <Text class="text-xs text-muted-foreground tabular-nums shrink-0">
                          {`${wf().steps.length} ${wf().steps.length === 1 ? "step" : "steps"}`}
                        </Text>
                      </View>
                      <View class="flex-row items-center gap-1.5 pl-3.5">
                        <Badge
                          label={wf().trigger ? "Trigger" : "Manual"}
                          variant={wf().trigger ? "secondary" : "outline"}
                        />
                        <If when={!wf().enabled}>
                          <Badge label="Disabled" variant="outline" />
                        </If>
                      </View>
                    </View>
                  );
                }}
              </Each>
            </If>
          </Scroll>
        </View>

        {/* Detail editor */}
        <If
          when={showEditor()}
          else={
            <EmptyState
              icon="git-branch"
              title="No workflow selected"
              description="Select a workflow from the list or create a new linear sequence of plugin steps."
              actions={
                <Button
                  variant="default"
                  size="sm"
                  icon="plus"
                  label="New workflow"
                  onPress={startCreateWorkflow}
                />
              }
            />
          }
        >
          <View class="flex-1 min-w-0 min-h-0 bg-background">
            {/* Editor toolbar */}
            <View class="shrink-0 flex-row items-center justify-between gap-3 border-b border-border px-6 py-3">
              <View class="flex-row items-center gap-3 min-w-0 flex-1">
                <View class="flex-1 max-w-sm">
                  <Input
                    value={draftName()}
                    placeholder="Workflow name"
                    invalid={Boolean(nameError())}
                    accessibilityLabel="Workflow name"
                    onChange={({ value }) => {
                      draftName.set(value);
                      if (nameError()) nameError.set(null);
                      markDirty();
                    }}
                  />
                </View>
                <View class="flex-row items-center gap-2 shrink-0">
                  <Switch
                    checked={draftEnabled()}
                    accessibilityLabel="Workflow enabled"
                    onCheckedChange={({ checked }) => {
                      draftEnabled.set(checked);
                      markDirty();
                    }}
                  />
                  <Text class="text-xs text-muted-foreground">
                    {draftEnabled() ? "Enabled" : "Disabled"}
                  </Text>
                </View>
                <If when={dirty()}>
                  <Badge label="Unsaved" variant="outline" />
                </If>
              </View>
              <View class="flex-row items-center gap-2 shrink-0">
                <If when={creatingWorkflow()}>
                  <Button
                    variant="ghost"
                    size="sm"
                    label="Cancel"
                    onPress={cancelCreateWorkflow}
                  />
                </If>
                <If when={!creatingWorkflow() && currentWorkflow()}>
                  <Button
                    variant="outline"
                    size="sm"
                    icon="sparkles"
                    label="Run"
                    onPress={() => runDialogOpen.set(true)}
                  />
                  <Button
                    variant="ghost"
                    size="iconSm"
                    icon="trash-2"
                    accessibilityLabel="Delete workflow"
                    onPress={() => void handleDelete()}
                  />
                </If>
                <Button
                  variant="default"
                  size="sm"
                  label={saving() ? "Saving…" : "Save workflow"}
                  disabled={saving()}
                  onPress={() => void handleSave()}
                />
              </View>
            </View>

            <Scroll class="flex-1" contentClass="p-6 gap-0">
              <View class="max-w-3xl w-full self-center">
                <If when={formError()}>
                  <View class="pb-4">
                    <Alert variant="destructive" icon="circle-alert">
                      <AlertDescription description={formError()} />
                    </Alert>
                  </View>
                </If>

                {/* Trigger card */}
                <SectionCard
                  title="Trigger"
                  description="Choose how this workflow starts."
                  headerRight={
                    <View class="flex-row rounded-md border border-border bg-muted/50 p-0.5 gap-0.5">
                      <View
                        role="button"
                        accessibilityLabel="Manual trigger only"
                        accessibilityState={{ selected: !draftHasTrigger() }}
                        onPress={() => {
                          animateNextLayout(MOTION.fast);
                          draftHasTrigger.set(false);
                          markDirty();
                        }}
                        class={`rounded px-2.5 py-1 transition-colors duration-180 ${
                          !draftHasTrigger()
                            ? "bg-background"
                            : "hover:bg-background/50"
                        }`}
                      >
                        <Text
                          class={`text-xs font-medium ${
                            !draftHasTrigger()
                              ? "text-foreground"
                              : "text-muted-foreground"
                          }`}
                        >
                          Manual
                        </Text>
                      </View>
                      <View
                        role="button"
                        accessibilityLabel="Plugin trigger"
                        accessibilityState={{ selected: draftHasTrigger() }}
                        onPress={() => {
                          animateNextLayout(MOTION.fast);
                          draftHasTrigger.set(true);
                          if (!draftTriggerInstanceId()) {
                            const first = triggerInstanceItems()[0]?.value ?? "";
                            draftTriggerInstanceId.set(first);
                            const inst = instanceMap().get(first);
                            const firstTrig = inst
                              ? pluginMap().get(inst.pluginId)?.triggers[0]?.id ?? ""
                              : "";
                            draftTriggerId.set(firstTrig);
                          }
                          markDirty();
                        }}
                        class={`rounded px-2.5 py-1 transition-colors duration-180 ${
                          draftHasTrigger()
                            ? "bg-background"
                            : "hover:bg-background/50"
                        }`}
                      >
                        <Text
                          class={`text-xs font-medium ${
                            draftHasTrigger()
                              ? "text-foreground"
                              : "text-muted-foreground"
                          }`}
                        >
                          Plugin trigger
                        </Text>
                      </View>
                    </View>
                  }
                >
                  <If
                    when={draftHasTrigger()}
                    else={
                      <Text class="text-xs text-muted-foreground">
                        Runs start only when triggered manually with a JSON payload.
                      </Text>
                    }
                  >
                    <View class="flex-row gap-3">
                      <View class="flex-1 gap-1.5">
                        <Text class="text-xs font-medium text-foreground">
                          Instance
                        </Text>
                        <Select
                          items={triggerInstanceItems()}
                          value={draftTriggerInstanceId() || null}
                          placeholder="Select instance"
                          accessibilityLabel="Trigger instance"
                          onValueChange={({ value }) => {
                            const nextInst = value ?? "";
                            draftTriggerInstanceId.set(nextInst);
                            const inst = instanceMap().get(nextInst);
                            const firstTrig = inst
                              ? pluginMap().get(inst.pluginId)?.triggers[0]?.id ?? ""
                              : "";
                            draftTriggerId.set(firstTrig);
                            markDirty();
                          }}
                        />
                      </View>
                      <View class="flex-1 gap-1.5">
                        <Text class="text-xs font-medium text-foreground">
                          Event
                        </Text>
                        <Select
                          items={availableTriggers()}
                          value={draftTriggerId() || null}
                          placeholder="Select trigger"
                          disabled={!draftTriggerInstanceId()}
                          accessibilityLabel="Trigger event"
                          onValueChange={({ value }) => {
                            draftTriggerId.set(value ?? "");
                            markDirty();
                          }}
                        />
                      </View>
                    </View>
                  </If>
                </SectionCard>

                {/* Steps stack */}
                <Each of={draftSteps()} key={(step) => step.uid}>
                  {(step, index) => {
                    const actionItems = computed<SelectItem[]>(() => {
                      const inst = instanceMap().get(step().instanceId);
                      if (!inst) return [];
                      const manifest = pluginMap().get(inst.pluginId);
                      if (!manifest) return [];
                      return manifest.actions.map((a) => ({
                        value: a.id,
                        title: `${a.name} (${a.id})`,
                      }));
                    });
                    const selectedAction = computed(() =>
                      actionForStep(step().instanceId, step().actionId),
                    );
                    const instanceRunning = computed(
                      () =>
                        instanceStateMap().get(step().instanceId)?.status ===
                        "running",
                    );
                    const errorsForStep = () => stepErrors()[step().uid] ?? {};
                    const variableFields = computed(() => variablesForStep(draftSteps(), index()));

                    return (
                      <View>
                        {/* Vertical connector */}
                        <View class="items-center py-0">
                          <View class="h-5 w-px bg-border" />
                        </View>

                        <View class="rounded-(--radius) border border-border bg-card overflow-hidden">
                          {/* Step header */}
                          <View class="flex-row items-center justify-between gap-3 border-b border-border bg-muted/30 px-4 py-2.5">
                            <View class="flex-row items-center gap-2.5 min-w-0 flex-1">
                              <View class="size-6 items-center justify-center rounded-md border border-border bg-background shrink-0">
                                <Text class="font-mono text-xs font-semibold text-foreground tabular-nums">
                                  {String(index() + 1).padStart(2, "0")}
                                </Text>
                              </View>
                              <View class="w-44">
                                <Input
                                  value={step().id}
                                  placeholder="step_id"
                                  accessibilityLabel={`Step ${index() + 1} ID`}
                                  class="font-mono"
                                  onChange={({ value }) =>
                                    updateStep(step().uid, { id: value })
                                  }
                                />
                              </View>
                              <View class="flex-row rounded-md border border-border bg-background p-0.5 gap-0.5 shrink-0">
                                <View
                                  role="button"
                                  accessibilityLabel={`Step ${index() + 1} auto mode`}
                                  accessibilityState={{
                                    selected: step().executionMode === "auto",
                                  }}
                                  onPress={() =>
                                    updateStep(step().uid, {
                                      executionMode: "auto",
                                    })
                                  }
                                  class={`rounded px-2 py-0.5 transition-colors duration-180 ${
                                    step().executionMode === "auto"
                                      ? "bg-muted"
                                      : "hover:bg-muted/40"
                                  }`}
                                >
                                  <Text
                                    class={`text-xs font-medium ${
                                      step().executionMode === "auto"
                                        ? "text-foreground"
                                        : "text-muted-foreground"
                                    }`}
                                  >
                                    Auto
                                  </Text>
                                </View>
                                <View
                                  role="button"
                                  accessibilityLabel={`Step ${index() + 1} manual mode`}
                                  accessibilityState={{
                                    selected: step().executionMode === "manual",
                                  }}
                                  onPress={() =>
                                    updateStep(step().uid, {
                                      executionMode: "manual",
                                    })
                                  }
                                  class={`rounded px-2 py-0.5 transition-colors duration-180 ${
                                    step().executionMode === "manual"
                                      ? "bg-warning-muted"
                                      : "hover:bg-muted/40"
                                  }`}
                                >
                                  <Text
                                    class={`text-xs font-medium ${
                                      step().executionMode === "manual"
                                        ? "text-warning"
                                        : "text-muted-foreground"
                                    }`}
                                  >
                                    Manual
                                  </Text>
                                </View>
                              </View>
                            </View>

                            <View class="flex-row items-center gap-0.5 shrink-0">
                              <Button
                                variant="ghost"
                                size="iconXs"
                                icon="chevron-up"
                                disabled={index() === 0}
                                accessibilityLabel={`Move step ${index() + 1} up`}
                                onPress={() => moveStep(index(), -1)}
                              />
                              <Button
                                variant="ghost"
                                size="iconXs"
                                icon="chevron-down"
                                disabled={index() === draftSteps().length - 1}
                                accessibilityLabel={`Move step ${index() + 1} down`}
                                onPress={() => moveStep(index(), 1)}
                              />
                              <Button
                                variant="ghost"
                                size="iconXs"
                                icon="copy"
                                accessibilityLabel={`Duplicate step ${index() + 1}`}
                                onPress={() => duplicateStep(index())}
                              />
                              <Button
                                variant="ghost"
                                size="iconXs"
                                icon="trash-2"
                                accessibilityLabel={`Remove step ${index() + 1}`}
                                onPress={() => removeStep(step().uid)}
                              />
                            </View>
                          </View>

                          {/* Step body */}
                          <View class="p-4 gap-4">
                            <View class="flex-row gap-3">
                              <View class="flex-1 gap-1.5">
                                <Text class="text-xs font-medium text-foreground">
                                  Instance
                                </Text>
                                <Select
                                  items={actionInstanceItems()}
                                  value={step().instanceId || null}
                                  placeholder="Select instance"
                                  accessibilityLabel={`Step ${index() + 1} instance`}
                                  onValueChange={({ value }) =>
                                    changeStepInstance(step().uid, value ?? "")
                                  }
                                />
                              </View>
                              <View class="flex-1 gap-1.5">
                                <Text class="text-xs font-medium text-foreground">
                                  Action
                                </Text>
                                <Select
                                  items={actionItems()}
                                  value={step().actionId || null}
                                  placeholder="Select action"
                                  disabled={!step().instanceId}
                                  accessibilityLabel={`Step ${index() + 1} action`}
                                  onValueChange={({ value }) =>
                                    changeStepAction(
                                      step().uid,
                                      step().instanceId,
                                      value ?? "",
                                    )
                                  }
                                />
                              </View>
                            </View>

                            <ConditionEditor
                              draft={step().condition}
                              fields={variableFields()}
                              whenFalse={step().whenFalse ?? "skip"}
                              showErrors={showConditionErrors()}
                              onChange={(condition) => updateStep(step().uid, condition === null ? { condition, whenFalse: undefined } : { condition })}
                              onPolicyChange={(whenFalse) => updateStep(step().uid, { whenFalse })}
                            />

                            <If when={selectedAction()}>
                              {(action) => (
                                <View class="gap-2.5 pt-2 border-t border-border">
                                  <View class="flex-row items-center gap-1.5">
                                    <Icon
                                      name="sliders"
                                      size={13}
                                      color="muted-foreground"
                                    />
                                    <Text class="text-xs font-semibold text-foreground">
                                      Parameters
                                    </Text>
                                  </View>
                                  <SchemaForm
                                    schema={action().schema}
                                    values={step().paramsValues}
                                    errors={errorsForStep()}
                                    allowTemplates
                                    variableFields={variableFields()}
                                    optionsInstanceId={step().instanceId}
                                    optionsInstanceRunning={instanceRunning()}
                                    onChange={(nextValues) =>
                                      updateStep(step().uid, {
                                        paramsValues: nextValues,
                                      })
                                    }
                                  />
                                </View>
                              )}
                            </If>
                          </View>
                        </View>
                      </View>
                    );
                  }}
                </Each>

                {/* Add step footer */}
                <View class="items-center">
                  <View class="h-5 w-px bg-border" />
                  <Button
                    variant="outline"
                    size="sm"
                    icon="plus"
                    label="Add step"
                    onPress={addStep}
                  />
                </View>
              </View>
            </Scroll>
          </View>
        </If>
      </View>

      <RunWorkflowDialog
        open={runDialogOpen()}
        workflow={currentWorkflow()}
        onOpenChange={(open) => runDialogOpen.set(open)}
      />
    </View>
  );
}
