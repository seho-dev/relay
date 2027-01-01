import { cleanup, Clipboard, computed, effect, List, Scroll, signal, Text, untracked, View } from "nsh";
import { archiveRun, executeQuickAction, getRun, rerunRun, resumeRun, runEndedByCondition, runStepStatus, saveRunDraft } from "../api/runs";
import {
  buildSubmissionPayload,
  initFormValues,
  validateFormValues,
} from "../api/schema";
import type { ActionDef, QuickActionDef, Run } from "../api/types";
import { SchemaForm } from "../components/SchemaForm";
import { route } from "../store/app";
import { captureSession, hasLoaded, isLoading, refreshAll, refreshVersion, serverUrl } from "../store/connection";
import { instanceMap, instances, instanceStateMap } from "../store/instances";
import { pluginMap } from "../store/plugins";
import { runs, upsertRun } from "../store/runs";
import { pushToast } from "../store/toasts";
import {
  Alert,
  AlertDescription,
  AlertTitle,
  animateNextLayout,
  Badge,
  Button,
  CodeBlock,
  confirmAction,
  EmptyState,
  Icon,
  Input,
  MOTION,
  PageHeader,
  SectionCard,
  StatusBadge,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Textarea,
} from "../ui";

const selectedRunId = signal<string | null>(null);
// Keep the lock if the user leaves Runs while the dialog or request is pending.
const pendingRunActions = signal(new Map<string, {
  kind: "archive" | "confirm-rerun" | "rerun";
  isCurrent: () => boolean;
}>());

function canRerunStep(run: Run, index: number, stepId: string): boolean {
  const result = run.steps[index];
  return (run.status === "failed" || run.status === "unknown") && index === run.cursor &&
    run.workflow.steps[index]?.id === stepId && result?.id === stepId && result.status === run.status &&
    (run.status !== "unknown" || Boolean(result.executionId));
}

type StatusFilter =
  | "all"
  | "waiting_approval"
  | "running"
  | "completed"
  | "filtered"
  | "failed"
  | "archived";

const STATUS_FILTERS: { id: StatusFilter; label: string }[] = [
  { id: "all", label: "All" },
  { id: "waiting_approval", label: "Needs approval" },
  { id: "running", label: "Running" },
  { id: "completed", label: "Completed" },
  { id: "filtered", label: "Filtered" },
  { id: "failed", label: "Failed" },
  { id: "archived", label: "Archived" },
];

function compareRunsByNewest(a: Run, b: Run): number {
  return b.createdAt - a.createdAt;
}

function formatRunTime(timestamp: number): string {
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  const now = new Date();
  const datePart =
    date.getFullYear() === now.getFullYear()
      ? `${pad(date.getMonth() + 1)}-${pad(date.getDate())}`
      : `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
  return `${datePart} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

interface AvailableQuickAction {
  key: string;
  instanceId: string;
  instanceName: string;
  instanceRunning: boolean;
  action: QuickActionDef;
  missingArtifacts: string[];
  available: boolean;
}

function findStepAction(
  instanceId: string,
  actionId: string,
): ActionDef | null {
  const inst = instanceMap().get(instanceId);
  if (!inst) return null;
  const manifest = pluginMap().get(inst.pluginId);
  if (!manifest) return null;
  return manifest.actions.find((a) => a.id === actionId) ?? null;
}

function ApprovalCard(props: { run: Run }) {
  const mode = signal<"form" | "json">("form");
  const formValues = signal<Record<string, unknown>>({});
  const formErrors = signal<Record<string, string>>({});
  const rawJson = signal("{}");
  const actionError = signal<string | null>(null);
  const busy = signal(false);
  const seededKey = signal("");
  let disposed = false;
  cleanup(() => { disposed = true; });

  const currentStep = () => props.run.workflow.steps[props.run.cursor] ?? null;
  const stepAction = () => {
    const step = currentStep();
    if (!step) return null;
    return findStepAction(step.instanceId, step.actionId);
  };
  const instanceRunning = () => {
    const step = currentStep();
    if (!step) return false;
    return instanceStateMap().get(step.instanceId)?.status === "running";
  };

  effect(() => {
    const run = props.run;
    const key = `${run.id}:${run.cursor}:${JSON.stringify(run.resolvedConfig ?? null)}`;
    if (key === seededKey()) return;
    seededKey.set(key);
    const configObj =
      run.resolvedConfig &&
      typeof run.resolvedConfig === "object" &&
      !Array.isArray(run.resolvedConfig)
        ? (run.resolvedConfig as Record<string, unknown>)
        : {};
    const action = stepAction();
    formValues.set(initFormValues(action?.schema, configObj, false).values);
    rawJson.set(JSON.stringify(run.resolvedConfig ?? {}, null, 2));
    formErrors.set({});
    actionError.set(null);
  });

  const resolvedPayload = (): { ok: true; value: unknown } | { ok: false } => {
    if (mode() === "json") {
      try {
        return { ok: true, value: JSON.parse(rawJson().trim() || "{}") };
      } catch {
        actionError.set("Draft JSON is invalid.");
        return { ok: false };
      }
    }
    const action = stepAction();
    const errs = validateFormValues(action?.schema, formValues(), {
      allowTemplates: false,
    });
    formErrors.set(errs);
    if (Object.keys(errs).length > 0) {
      actionError.set("Fix the highlighted parameters before continuing.");
      return { ok: false };
    }
    return {
      ok: true,
      value: buildSubmissionPayload(action?.schema, formValues(), {
        allowTemplates: false,
      }),
    };
  };

  const handleSaveDraft = async () => {
    const step = currentStep();
    if (!step || busy()) return;
    const parsed = resolvedPayload();
    if (!parsed.ok) return;
    const { base, isCurrent } = captureSession();
    const id = props.run.id;
    busy.set(true);
    actionError.set(null);
    try {
      const updated = await saveRunDraft(base, id, step.id, parsed.value);
      if (!isCurrent()) return;
      upsertRun(updated);
      pushToast("success", "Draft saved");
    } catch (error) {
      if (!disposed && isCurrent() && props.run.id === id && currentStep()?.id === step.id) {
        actionError.set(error instanceof Error ? error.message : String(error));
      }
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  const handleResume = async (resumeMode: "step" | "all") => {
    const step = currentStep();
    if (!step || busy()) return;
    const { base, isCurrent } = captureSession();
    const id = props.run.id;
    busy.set(true);
    actionError.set(null);
    try {
      const updated = await resumeRun(base, id, step.id, resumeMode);
      if (!isCurrent()) return;
      upsertRun(updated);
      pushToast("info", resumeMode === "all" ? "Approved remaining steps" : "Step approved");
    } catch (error) {
      if (!disposed && isCurrent() && props.run.id === id && currentStep()?.id === step.id) {
        actionError.set(error instanceof Error ? error.message : String(error));
      }
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  return (
    <View class="rounded-(--radius) border border-warning/40 bg-warning-muted/40 overflow-hidden">
      <View class="flex-row items-center justify-between gap-3 border-b border-warning/30 px-4 py-3">
        <View class="flex-row items-center gap-2 min-w-0 flex-1">
          <Icon name="pause-circle" size={16} color="warning" />
          <View class="min-w-0 flex-1">
            <Text class="text-sm font-semibold text-foreground">
              {`Approval required: ${currentStep()?.id ?? "current step"}`}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {`${stepAction()?.name ?? currentStep()?.actionId ?? ""} · edits apply to this run only`}
            </Text>
          </View>
        </View>
        <View class="flex-row rounded-md border border-border bg-background p-0.5 gap-0.5 shrink-0">
          <View
            role="button"
            accessibilityLabel="Form draft editor"
            accessibilityState={{ selected: mode() === "form" }}
            onPress={() => {
              mode.set("form");
              actionError.set(null);
            }}
            class={`rounded px-2 py-0.5 ${mode() === "form" ? "bg-muted" : "hover:bg-muted/50"}`}
          >
            <Text class="text-xs font-medium text-foreground">Form</Text>
          </View>
          <View
            role="button"
            accessibilityLabel="Raw JSON draft editor"
            accessibilityState={{ selected: mode() === "json" }}
            onPress={() => {
              rawJson.set(
                JSON.stringify(
                  buildSubmissionPayload(stepAction()?.schema, formValues(), {
                    allowTemplates: false,
                  }),
                  null,
                  2,
                ),
              );
              mode.set("json");
              actionError.set(null);
            }}
            class={`rounded px-2 py-0.5 ${mode() === "json" ? "bg-muted" : "hover:bg-muted/50"}`}
          >
            <Text class="text-xs font-medium text-foreground">JSON</Text>
          </View>
        </View>
      </View>

      <View class="p-4 gap-3 bg-card">
        <If when={actionError()}>
          <Alert variant="destructive" icon="circle-alert">
            <AlertDescription description={actionError()} />
          </Alert>
        </If>

        <If
          when={mode() === "json"}
          else={
            <SchemaForm
              schema={stepAction()?.schema}
              values={formValues()}
              errors={formErrors()}
              allowTemplates={false}
              optionsInstanceId={currentStep()?.instanceId}
              optionsInstanceRunning={instanceRunning()}
              onChange={(next) => {
                formValues.set(next);
                actionError.set(null);
              }}
            />
          }
        >
          <Textarea
            value={rawJson()}
            accessibilityLabel="Draft resolved config JSON"
            class="font-mono min-h-32"
            onChange={({ value }) => rawJson.set(value)}
          />
        </If>

        <View class="flex-row items-center justify-end gap-2 pt-2 border-t border-border">
          <Button
            variant="outline"
            size="sm"
            label="Save draft"
            disabled={busy()}
            onPress={() => void handleSaveDraft()}
          />
          <Button
            variant="secondary"
            size="sm"
            label="Approve all"
            disabled={busy()}
            onPress={() => void handleResume("all")}
          />
          <Button
            variant="default"
            size="sm"
            label={busy() ? "Resuming…" : "Approve step"}
            disabled={busy()}
            onPress={() => void handleResume("step")}
          />
        </View>
      </View>
    </View>
  );
}

function QuickActionsPanel(props: { run: Run }) {
  const selectedKey = signal<string | null>(null);
  const qaValues = signal<Record<string, unknown>>({});
  const qaErrors = signal<Record<string, string>>({});
  const qaError = signal<string | null>(null);
  const qaBusy = signal(false);
  let disposed = false;
  let choiceVersion = 0;
  cleanup(() => { disposed = true; });

  const artifactKinds = computed(() => {
    const set = new Set<string>();
    for (const a of props.run.artifacts) {
      set.add(a.kind);
    }
    return set;
  });

  const catalog = computed<AvailableQuickAction[]>(() => {
    const list: AvailableQuickAction[] = [];
    const present = artifactKinds();
    for (const inst of instances()) {
      const manifest = pluginMap().get(inst.pluginId);
      if (!manifest || manifest.quickActions.length === 0) continue;
      const running =
        inst.enabled && instanceStateMap().get(inst.id)?.status === "running";
      for (const action of manifest.quickActions) {
        const missing = action.requires.filter((kind) => !present.has(kind));
        list.push({
          key: `${inst.id}::${action.id}`,
          instanceId: inst.id,
          instanceName: inst.name,
          instanceRunning: running,
          action,
          missingArtifacts: missing,
          available:
            props.run.status !== "archived" && running && missing.length === 0,
        });
      }
    }
    return list;
  });

  const activeItem = computed(
    () => catalog().find((item) => item.key === selectedKey()) ?? null,
  );

  const choose = (item: AvailableQuickAction) => {
    choiceVersion += 1;
    selectedKey.set(item.key);
    qaValues.set(initFormValues(item.action.schema, null, false).values);
    qaErrors.set({});
    qaError.set(null);
  };

  const execute = async () => {
    const item = activeItem();
    if (!item || qaBusy()) return;
    const errs = validateFormValues(item.action.schema, qaValues(), {
      allowTemplates: false,
    });
    qaErrors.set(errs);
    if (Object.keys(errs).length > 0) return;
    const params = buildSubmissionPayload(item.action.schema, qaValues(), {
      allowTemplates: false,
    });
    const { base, isCurrent: isCurrentSession } = captureSession();
    const id = props.run.id;
    const version = choiceVersion;
    const isCurrent = () =>
      !disposed && isCurrentSession() && props.run.id === id &&
      selectedKey() === item.key && choiceVersion === version;
    qaBusy.set(true);
    qaError.set(null);
    try {
      const updated = await executeQuickAction(
        base,
        id,
        item.action.id,
        item.instanceId,
        params,
      );
      if (!isCurrentSession()) return;
      upsertRun(updated);
      pushToast("success", "Quick action finished", item.action.id);
      if (isCurrent()) selectedKey.set(null);
    } catch (error) {
      if (isCurrent()) qaError.set(error instanceof Error ? error.message : String(error));
    } finally {
      if (!disposed) qaBusy.set(false);
    }
  };

  return (
    <View class="gap-4">
      <SectionCard
        title="Available quick actions"
        description="Actions whose required artifacts are already collected in this run."
      >
        <If
          when={catalog().length > 0}
          else={
            <Text class="text-xs text-muted-foreground">
              No configured plugin instances declare quick actions.
            </Text>
          }
        >
          <View class="gap-2">
            <Each of={catalog()} key={(item) => item.key}>
              {(item) => {
                const isSelected = () => selectedKey() === item().key;
                return (
                  <View
                    class={`flex-row items-center justify-between gap-3 rounded-md border p-3 ${
                      isSelected()
                        ? "border-primary bg-primary/5"
                        : "border-border bg-background"
                    }`}
                  >
                    <View class="gap-0.5 min-w-0 flex-1">
                      <View class="flex-row items-center gap-2">
                        <Icon name="zap" size={13} color={item().available ? "primary" : "muted-foreground"} />
                        <Text class="text-sm font-medium text-foreground">
                          {item().action.name}
                        </Text>
                        <Text class="font-mono text-xs text-muted-foreground">
                          {item().action.id}
                        </Text>
                      </View>
                      <Text class="text-xs text-muted-foreground">
                        {item().missingArtifacts.length > 0
                          ? `Requires missing artifact: ${item().missingArtifacts.join(", ")}`
                          : !item().instanceRunning
                            ? `Instance “${item().instanceName}” is not running`
                            : `Instance: ${item().instanceName}`}
                      </Text>
                    </View>
                    <Button
                      variant={isSelected() ? "secondary" : "outline"}
                      size="xs"
                      label={isSelected() ? "Selected" : "Configure"}
                      disabled={!item().available}
                      onPress={() => choose(item())}
                    />
                  </View>
                );
              }}
            </Each>
          </View>
        </If>

        <If when={activeItem()}>
          {(item) => (
            <View class="mt-2 pt-3 border-t border-border gap-3">
              <Text class="text-xs font-semibold text-foreground">
                {`Run “${item().action.name}” on ${item().instanceName}`}
              </Text>
              <If when={qaError()}>
                <Alert variant="destructive" icon="circle-alert">
                  <AlertDescription description={qaError()} />
                </Alert>
              </If>
              <SchemaForm
                schema={item().action.schema}
                values={qaValues()}
                errors={qaErrors()}
                allowTemplates={false}
                optionsInstanceId={item().instanceId}
                optionsInstanceRunning={item().instanceRunning}
                onChange={(next) => qaValues.set(next)}
              />
              <View class="flex-row justify-end gap-2">
                <Button
                  variant="ghost"
                  size="sm"
                  label="Cancel"
                  onPress={() => selectedKey.set(null)}
                />
                <Button
                  variant="default"
                  size="sm"
                  label={qaBusy() ? "Running…" : "Run quick action"}
                  disabled={qaBusy()}
                  onPress={() => void execute()}
                />
              </View>
            </View>
          )}
        </If>
      </SectionCard>

      <If when={props.run.quickActions.length > 0}>
        <SectionCard title="Quick action history">
          <View class="gap-3">
            <Each of={props.run.quickActions} key={(qa) => qa.executionId}>
              {(qa) => (
                <View class="rounded-md border border-border p-3 gap-2">
                  <View class="flex-row items-center justify-between gap-2">
                    <Text class="font-mono text-xs font-medium text-foreground">
                      {qa().actionId}
                    </Text>
                    <StatusBadge status={qa().status} compact />
                  </View>
                  <If when={qa().error}>
                    <Alert variant="destructive" icon="circle-alert">
                      <AlertDescription description={qa().error} />
                    </Alert>
                  </If>
                  <If when={qa().result}>
                    <CodeBlock
                      title="Output"
                      compact
                      content={JSON.stringify(qa().result?.output, null, 2)}
                    />
                  </If>
                </View>
              )}
            </Each>
          </View>
        </SectionCard>
      </If>
    </View>
  );
}

export function RunsPage(props: {
  sidebarCollapsed: boolean;
  onExpandSidebar: () => void;
}) {
  const filter = signal<StatusFilter>("all");
  const query = signal("");
  const activeTab = signal("steps");
  const expandedSteps = signal<Record<string, boolean>>({});
  let disposed = false;
  let runRequest: AbortController | undefined;
  cleanup(() => {
    disposed = true;
    runRequest?.abort();
  });

  const selectRun = async (id: string) => {
    runRequest?.abort();
    const controller = new AbortController();
    runRequest = controller;
    const { base, isCurrent } = captureSession();
    const previous = runs().find((run) => run.id === id);
    selectedRunId.set(id);
    try {
      const fresh = await getRun(base, id, controller.signal);
      if (!controller.signal.aborted && isCurrent() && selectedRunId() === id &&
          runs().find((run) => run.id === id) === previous) {
        upsertRun(fresh);
      }
    } catch {
      // Keep the cached snapshot.
    } finally {
      if (runRequest === controller) runRequest = undefined;
    }
  };

  const sortedRuns = computed(() => [...runs()].sort(compareRunsByNewest));

  effect(() => {
    refreshVersion();
    untracked(() => {
      const list = sortedRuns();
      if (!list.some((run) => run.id === selectedRunId())) {
        selectedRunId.set(list[0]?.id ?? null);
      }
    });
  });

  effect(() => {
    const next = route();
    if (next.page !== "runs" || !next.runId) return;
    const id = next.runId;
    untracked(() => {
      if (runs().some((run) => run.id === id)) {
        runRequest?.abort();
        selectedRunId.set(id);
      } else {
        void selectRun(id);
      }
    });
  });

  const filteredRuns = computed(() => {
    const f = filter();
    const q = query().trim().toLowerCase();
    return sortedRuns()
      .filter((run) => {
        if (f === "failed") {
          return run.status === "failed" || run.status === "unknown";
        }
        if (f !== "all" && run.status !== f) return false;
        return true;
      })
      .filter((run) => {
        if (!q) return true;
        return (
          run.workflow.name.toLowerCase().includes(q) ||
          run.id.toLowerCase().includes(q)
        );
      });
  });

  const currentRun = computed(() => {
    const id = selectedRunId();
    if (!id) return null;
    return runs().find((r) => r.id === id) ?? null;
  });
  const pendingAction = () => {
    const pending = pendingRunActions().get(JSON.stringify([serverUrl(), selectedRunId()]));
    return pending?.isCurrent() ? pending.kind : undefined;
  };
  const canArchive = (run: Run) => run.status !== "running" && run.status !== "archived";

  const toggleStepExpand = (stepId: string) => {
    animateNextLayout(MOTION.fast);
    expandedSteps.update((prev) => ({ ...prev, [stepId]: !prev[stepId] }));
  };

  const handleRunAction = async (rerun?: { stepId: string; index: number }) => {
    const run = currentRun();
    if (disposed || !hasLoaded() || !run || pendingAction()) return;
    if (rerun ? !canRerunStep(run, rerun.index, rerun.stepId) : !canArchive(run)) return;
    const { base, isCurrent } = captureSession();
    const key = JSON.stringify([base, run.id]);
    pendingRunActions.update((actions) => new Map(actions).set(key, { kind: rerun ? "confirm-rerun" : "archive", isCurrent }));
    try {
      const acknowledgeUnknown = run.status === "unknown";
      const executionId = rerun ? run.steps[rerun.index]?.executionId : undefined;
      if (rerun) {
        const { index, stepId } = rerun;
        const confirmed = await confirmAction({
          title: "Rerun this step?",
          description: `Step: ${stepId}\n\n${acknowledgeUnknown
            ? "The previous attempt may have already taken effect. Rerunning could repeat external actions."
            : "Earlier successful steps won’t run again."}`,
          confirmLabel: "Rerun step",
          destructive: acknowledgeUnknown,
        });
        if (!confirmed || disposed || route().page !== "runs" || !hasLoaded() || !isCurrent()) return;
        const latest = currentRun();
        if (latest?.id !== run.id || latest.status !== run.status || !canRerunStep(latest, index, stepId) ||
          latest.steps[index]?.executionId !== executionId) return;
        pendingRunActions.update((actions) => new Map(actions).set(key, { kind: "rerun", isCurrent }));
      }
      const updated = rerun
        ? await rerunRun(base, run.id, rerun.stepId, acknowledgeUnknown ? executionId ?? undefined : undefined)
        : await archiveRun(base, run.id);
      if (!isCurrent()) return;
      upsertRun(updated);
      if (!rerun) pushToast("info", "Run archived");
    } catch (error) {
      if (!isCurrent()) return;
      if (rerun && (route().page !== "runs" || selectedRunId() !== run.id)) return;
      pushToast(
        "error",
        rerun ? "Could not rerun step" : "Could not archive run",
        error instanceof Error ? error.message : String(error),
      );
    } finally {
      pendingRunActions.update((actions) => {
        if (actions.get(key)?.isCurrent !== isCurrent) return actions;
        const next = new Map(actions);
        next.delete(key);
        return next;
      });
    }
  };

  const copyText = async (text: string, label: string) => {
    try {
      await Clipboard.writeText(text);
      pushToast("info", `Copied ${label}`);
    } catch {
      // Ignore clipboard failures.
    }
  };

  return (
    <View class="flex-1 min-h-0 bg-background">
      <PageHeader
        title="Runs"
        subtitle={`${runs().length} recorded`}
        sidebarCollapsed={props.sidebarCollapsed}
        onExpandSidebar={props.onExpandSidebar}
        actions={
          <Button
            variant="outline"
            size="sm"
            icon="refresh-cw"
            label="Refresh"
            disabled={isLoading()}
            onPress={() => void refreshAll()}
          />
        }
      />

      {/* Filter bar */}
      <View class="shrink-0 flex-row items-center justify-between gap-3 border-b border-border px-4 py-2">
        <View class="flex-row flex-wrap items-center gap-1">
          <Each of={STATUS_FILTERS} key={(f) => f.id}>
            {(f) => {
              const selected = () => filter() === f().id;
              return (
                <View
                  role="button"
                  accessibilityLabel={`Filter runs: ${f().label}`}
                  accessibilityState={{ selected: selected() }}
                  onPress={() => filter.set(f().id)}
                  class={`rounded-md px-2.5 py-1 transition-colors duration-180 ${
                    selected()
                      ? "bg-accent"
                      : "hover:bg-muted/70"
                  }`}
                >
                  <Text
                    class={`text-xs font-medium ${
                      selected()
                        ? "text-accent-foreground"
                        : "text-muted-foreground"
                    }`}
                  >
                    {f().label}
                  </Text>
                </View>
              );
            }}
          </Each>
        </View>
        <View class="w-56">
          <Input
            type="search"
            value={query()}
            placeholder="Search runs…"
            accessibilityLabel="Search runs"
            onChange={({ value }) => query.set(value)}
          />
        </View>
      </View>

      <View class="flex-1 flex-row min-h-0">
        {/* Virtualized master list */}
        <View class="w-80 shrink-0 border-r border-border bg-background">
          <If
            when={filteredRuns().length > 0}
            else={
              <View class="flex-1 items-center justify-center p-6">
                <Text class="text-xs text-muted-foreground text-center">
                  No runs match the current filter.
                </Text>
              </View>
            }
          >
            <List
              each={filteredRuns()}
              keyExtractor={(run) => run.id}
              estimatedItemSize={68}
              class="flex-1"
            >
              {(run) => {
                // Recycled cells read selection from the page signal.
                const selected = () => selectedRunId() === run().id;
                return (
                  <View
                    role="button"
                    accessibilityLabel={`${run().workflow.name} ${run().id.slice(0, 8)}`}
                    accessibilityState={{ selected: selected() }}
                    onPress={() => void selectRun(run().id)}
                    class={`border-b border-border px-3.5 py-3 gap-1.5 transition-colors duration-120 active:bg-accent ${
                      selected() ? "bg-accent" : "hover:bg-muted/60"
                    }`}
                  >
                    <View class="flex-row items-center justify-between gap-2">
                      <Text
                        style={{ numberOfLines: 1 }}
                        class="text-sm font-medium text-foreground min-w-0 flex-1"
                      >
                        {run().workflow.name}
                      </Text>
                      <StatusBadge status={run().status} compact />
                    </View>
                    <View class="flex-row items-center justify-between gap-2">
                      <Text
                        style={{ numberOfLines: 1 }}
                        class="font-mono text-xs text-muted-foreground tabular-nums min-w-0 flex-1"
                      >
                        {`${run().id.slice(0, 8)} · ${formatRunTime(run().createdAt)}`}
                      </Text>
                      <Text class="text-xs text-muted-foreground tabular-nums shrink-0">
                        {`${run().steps.length}/${run().workflow.steps.length} steps`}
                      </Text>
                    </View>
                  </View>
                );
              }}
            </List>
          </If>
        </View>

        {/* Inspector */}
        <If
          when={currentRun()}
          else={
            <EmptyState
              icon="play-circle"
              title="No run selected"
              description="Choose a run from the list to inspect steps, live logs, approvals, and quick actions."
            />
          }
        >
          {(run) => (
            <View class="flex-1 min-w-0 min-h-0 bg-background">
              <View class="shrink-0 flex-row items-center justify-between gap-3 border-b border-border px-6 py-3">
                <View class="gap-1 min-w-0 flex-1">
                  <View class="flex-row items-center gap-2.5 flex-wrap">
                    <Text class="text-sm font-semibold text-foreground">
                      {run().workflow.name}
                    </Text>
                    <StatusBadge status={run().status} />
                  </View>
                  <View class="flex-row items-center gap-2">
                    <Text
                      style={{ userSelect: "text" }}
                      class="font-mono text-xs text-muted-foreground"
                    >
                      {run().id}
                    </Text>
                    <Button
                      variant="ghost"
                      size="iconXs"
                      icon="copy"
                      accessibilityLabel="Copy run ID"
                      onPress={() => void copyText(run().id, "run ID")}
                    />
                    <Text class="text-xs text-muted-foreground tabular-nums">
                      {formatRunTime(run().createdAt)}
                    </Text>
                  </View>
                </View>
                <Button
                  variant="outline"
                  size="sm"
                  label={pendingAction() === "archive" ? "Archiving…" : "Archive"}
                  disabled={!hasLoaded() || Boolean(pendingAction()) || !canArchive(run())}
                  onPress={() => void handleRunAction()}
                />
              </View>

              <Scroll class="flex-1" contentClass="p-6 gap-5">
                <View class="max-w-3xl w-full self-center gap-5">
                  <If when={runEndedByCondition(run())}>
                    <Text class="text-xs text-muted-foreground">A step condition ended this run.</Text>
                  </If>
                  <If when={run().error && !runEndedByCondition(run())}>
                    <Alert variant="destructive" icon="circle-alert">
                      <AlertTitle title={run().status === "unknown" ? "Execution outcome unknown" : "Run failed"} />
                      <AlertDescription description={run().error} />
                    </Alert>
                  </If>

                  <If when={run().status === "waiting_approval"}>
                    <ApprovalCard run={run()} />
                  </If>

                  <Tabs
                    value={activeTab()}
                    onValueChange={({ value }) => activeTab.set(value)}
                  >
                    <TabsList>
                      <TabsTrigger value="steps" label={`Steps (${run().workflow.steps.length})`} />
                      <TabsTrigger value="logs" label={`Logs (${run().logs.length})`} />
                      <TabsTrigger value="quick" label="Quick Actions" />
                      <TabsTrigger value="context" label={`Context (${run().artifacts.length})`} />
                    </TabsList>

                    <TabsContent value="steps">
                      <View class="pt-4 gap-3">
                        <Each
                          of={run().workflow.steps}
                          key={(step) => step.id}
                        >
                          {(step, idx) => {
                            const result = () => run().steps[idx()] ?? null;
                            const status = () => runStepStatus(run(), idx());
                            const expanded = () =>
                              Boolean(expandedSteps()[`${run().id}:${step().id}`]);
                            return (
                              <View class="rounded-(--radius) border border-border bg-card overflow-hidden">
                                <View class="flex-row items-center">
                                  <View
                                    role="button"
                                    accessibilityLabel={`Toggle step ${step().id} details`}
                                    accessibilityState={{ expanded: expanded() }}
                                    onPress={() =>
                                      toggleStepExpand(`${run().id}:${step().id}`)
                                    }
                                    class="flex-1 min-w-0 flex-row items-center justify-between gap-3 px-4 py-3 hover:bg-muted/40 transition-colors duration-120"
                                  >
                                    <View class="flex-row items-center gap-2.5 min-w-0 flex-1">
                                      <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                                        {String(idx() + 1).padStart(2, "0")}
                                      </Text>
                                      <Text class="font-mono text-xs font-medium text-foreground">
                                        {step().id}
                                      </Text>
                                      <Text
                                        style={{ numberOfLines: 1 }}
                                        class="text-xs text-muted-foreground min-w-0"
                                      >
                                        {step().actionId}
                                      </Text>
                                      <If when={step().executionMode === "manual"}>
                                        <Badge label="Manual" variant="outline" />
                                      </If>
                                    </View>
                                    <View class="flex-row items-center gap-2 shrink-0">
                                      <StatusBadge status={status()} compact />
                                      <Icon
                                        name={expanded() ? "chevron-up" : "chevron-down"}
                                        size={14}
                                        color="muted-foreground"
                                      />
                                    </View>
                                  </View>
                                  <If when={hasLoaded() && canRerunStep(run(), idx(), step().id)}>
                                    <Button
                                      variant="outline"
                                      size="xs"
                                      class="mr-4 min-w-24 duration-120 motion-reduce:transition-none"
                                      label={pendingAction() === "rerun" ? "Rerunning…" : "Rerun"}
                                      disabled={Boolean(pendingAction())}
                                      onPress={() => void handleRunAction({ stepId: step().id, index: idx() })}
                                    />
                                  </If>
                                </View>

                                <If when={expanded()}>
                                  <View class="border-t border-border p-4 gap-3 bg-background">
                                    <If when={result()?.error}>
                                      <Alert variant="destructive" icon="circle-alert">
                                        <AlertDescription description={result()?.error} />
                                      </Alert>
                                    </If>
                                    <CodeBlock
                                      title={status() === "not_run" ? "Configured parameters" : "Resolved config"}
                                      compact
                                      content={JSON.stringify(
                                        (status() === "waiting_approval"
                                          ? run().resolvedConfig
                                          : result()?.resolvedConfig) ?? step().params,
                                        null,
                                        2,
                                      )}
                                    />
                                    <If when={result() && result()!.output !== null && result()!.output !== undefined}>
                                      <CodeBlock
                                        title="Output"
                                        compact
                                        content={JSON.stringify(
                                          result()?.output,
                                          null,
                                          2,
                                        )}
                                      />
                                    </If>
                                  </View>
                                </If>
                              </View>
                            );
                          }}
                        </Each>
                      </View>
                    </TabsContent>

                    <TabsContent value="logs">
                      <View class="pt-4 gap-3">
                        <View class="flex-row items-center justify-between">
                          <Text class="text-xs text-muted-foreground tabular-nums">
                            {`${run().logs.length} log ${run().logs.length === 1 ? "line" : "lines"}`}
                          </Text>
                          <Button
                            variant="outline"
                            size="xs"
                            icon="copy"
                            label="Copy logs"
                            disabled={run().logs.length === 0}
                            onPress={() =>
                              void copyText(run().logs.join("\n"), "logs")
                            }
                          />
                        </View>
                        <View class="rounded-(--radius) border border-border bg-muted/40 min-h-60 max-h-96 overflow-hidden">
                          <If
                            when={run().logs.length > 0}
                            else={
                              <View class="p-6 items-center">
                                <Text class="text-xs text-muted-foreground">
                                  No log output recorded for this run.
                                </Text>
                              </View>
                            }
                          >
                            <List
                              each={run().logs}
                              keyExtractor={(_line, index) => `${run().id}-${index}`}
                              estimatedItemSize={24}
                              class="h-72"
                            >
                              {(line, index) => (
                                <View class="flex-row gap-3 px-3 py-1 border-b border-border/40">
                                  <Text class="w-8 font-mono text-xs text-muted-foreground tabular-nums">
                                    {String(index() + 1)}
                                  </Text>
                                  <Text
                                    style={{ userSelect: "text" }}
                                    class="flex-1 font-mono text-xs text-foreground"
                                  >
                                    {line()}
                                  </Text>
                                </View>
                              )}
                            </List>
                          </If>
                        </View>
                      </View>
                    </TabsContent>

                    <TabsContent value="quick">
                      <View class="pt-4">
                        <QuickActionsPanel run={run()} />
                      </View>
                    </TabsContent>

                    <TabsContent value="context">
                      <View class="pt-4 gap-4">
                        <CodeBlock
                          title="Trigger payload"
                          content={JSON.stringify(run().trigger ?? {}, null, 2)}
                        />
                        <SectionCard
                          title="Collected artifacts"
                          description="Accumulated from completed steps and quick actions."
                        >
                          <If
                            when={run().artifacts.length > 0}
                            else={
                              <Text class="text-xs text-muted-foreground">
                                No artifacts collected yet.
                              </Text>
                            }
                          >
                            <View class="gap-3">
                              <Each
                                of={run().artifacts}
                                key={(_a, idx) => `${run().id}-art-${idx}`}
                              >
                                {(artifact) => (
                                  <View class="gap-2">
                                    <Badge
                                      label={artifact().kind}
                                      variant="secondary"
                                    />
                                    <CodeBlock
                                      title={artifact().kind}
                                      compact
                                      content={JSON.stringify(
                                        artifact().data,
                                        null,
                                        2,
                                      )}
                                    />
                                  </View>
                                )}
                              </Each>
                            </View>
                          </If>
                        </SectionCard>
                      </View>
                    </TabsContent>
                  </Tabs>
                </View>
              </Scroll>
            </View>
          )}
        </If>
      </View>
    </View>
  );
}
