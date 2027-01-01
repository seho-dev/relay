import { computed, signal } from "nsh";
import type { Run, RunStatus } from "../api/types";

const _runs = signal<Run[]>([]);
const hydration = new Map<string, symbol>();

export const runs = () => _runs();

export const pendingApprovalCount = computed(() => {
  let count = 0;
  for (const run of _runs()) {
    if (run.status === "waiting_approval") count += 1;
  }
  return count;
});

export function replaceRuns(list: Run[]) {
  hydration.clear();
  _runs.set(list);
}

function withLiveLogs(run: Run, live?: Run): Run {
  // Indexed events and snapshots both produce contiguous prefixes of persisted logs.
  return live && live.logs.length > run.logs.length ? { ...run, logs: live.logs } : run;
}

export function reconcileRuns(list: Run[], previous: Run[], events: ReadonlyMap<string, unknown>) {
  const before = new Set(previous.map((run) => run.id));
  const live = new Map(_runs().map((run) => [run.id, run]));
  const next = new Map(list.map((run) => [run.id, withLiveLogs(run, live.get(run.id))]));
  for (const [id, run] of live) {
    if (!before.has(id) && !next.has(id)) next.set(id, run);
  }
  for (const [id, state] of events) {
    const run = next.get(id) ?? live.get(id);
    if (run) next.set(id, withRunState(run, state));
  }
  for (const id of next.keys()) hydration.delete(id);
  _runs.set([...next.values()]);
}

export function upsertRun(run: Run) {
  hydration.delete(run.id);
  _runs.update((list) => {
    const idx = list.findIndex((r) => r.id === run.id);
    if (idx === -1) return [run, ...list];
    return list.map((item, i) => (i === idx ? withLiveLogs(run, item) : item));
  });
}

export function appendRunLog(runId: string, index: number, line: string): boolean {
  const run = _runs().find((item) => item.id === runId);
  if (!run || index > run.logs.length) return false;
  if (index === run.logs.length) {
    _runs.update((list) => list.map((item) => item === run ? { ...run, logs: [...run.logs, line] } : item));
  }
  return true;
}

function withRunState(run: Run, data: unknown): Run {
  const next = data as { status?: RunStatus; cursor?: number };
  if (!next?.status) return run;
  return {
    ...run,
    status: next.status,
    cursor: typeof next.cursor === "number" ? next.cursor : run.cursor,
  };
}

export function patchRunFromEvent(runId: string, data: unknown) {
  hydration.delete(runId);
  _runs.update((list) => list.map((run) => run.id === runId ? withRunState(run, data) : run));
}

export async function hydrateRun(runId: string, load: () => Promise<Run>, signal: AbortSignal) {
  if (signal.aborted) return;
  const request = Symbol();
  hydration.set(runId, request);
  try {
    const run = await load();
    if (!signal.aborted && hydration.get(runId) === request) upsertRun(run);
  } catch {
    // Ignore transient WS hydration errors; manual refresh recovers.
  } finally {
    if (hydration.get(runId) === request) hydration.delete(runId);
  }
}
