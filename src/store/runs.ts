import { computed, signal } from "nsh";
import * as runsApi from "../api/runs";
import type { Run, RunStatus } from "../api/types";

const _runs = signal<Run[]>([]);

export const runs = () => _runs();

export const pendingApprovalCount = computed(() => {
  let count = 0;
  for (const run of _runs()) {
    if (run.status === "waiting_approval") count += 1;
  }
  return count;
});

export function replaceRuns(list: Run[]) {
  _runs.set(list);
}

export function upsertRun(run: Run) {
  _runs.update((list) => {
    const idx = list.findIndex((r) => r.id === run.id);
    if (idx === -1) return [run, ...list];
    return list.map((item, i) => (i === idx ? run : item));
  });
}

export function appendRunLog(runId: string, line: string) {
  _runs.update((list) =>
    list.map((run) =>
      run.id === runId ? { ...run, logs: [...run.logs, line] } : run,
    ),
  );
}

export async function updateRunFromEvent(
  runId: string,
  data: unknown,
  base: string,
  api: Pick<typeof runsApi, "getRun" | "listRuns"> = runsApi,
): Promise<void> {
  const next = data as { status?: RunStatus; cursor?: number };
  const exists = _runs().some((run) => run.id === runId);
  if (exists && next?.status) {
    _runs.update((list) =>
      list.map((run) =>
        run.id === runId
          ? {
              ...run,
              status: next.status ?? run.status,
              cursor: typeof next.cursor === "number" ? next.cursor : run.cursor,
            }
          : run,
      ),
    );
  }

  try {
    if (exists) {
      upsertRun(await api.getRun(base, runId));
    } else {
      replaceRuns(await api.listRuns(base));
    }
  } catch {
    // Ignore transient WS hydration errors; manual refresh recovers.
  }
}
