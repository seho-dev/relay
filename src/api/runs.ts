import { jsonInit, requestJson } from "./http";
import type { Run } from "./types";

export function listRuns(base: string, signal?: AbortSignal) {
  return requestJson<Run[]>(base, "/api/runs", { signal });
}

export function getRun(base: string, id: string, signal?: AbortSignal) {
  return requestJson<Run>(base, `/api/runs/${encodeURIComponent(id)}`, { signal });
}

export function saveRunDraft(
  base: string,
  id: string,
  stepId: string,
  resolvedConfig: unknown,
) {
  return requestJson<Run>(
    base,
    `/api/runs/${encodeURIComponent(id)}/draft`,
    jsonInit("PATCH", { stepId, resolvedConfig }),
  );
}

export function resumeRun(
  base: string,
  id: string,
  stepId: string,
  mode: "step" | "all",
) {
  return requestJson<Run>(
    base,
    `/api/runs/${encodeURIComponent(id)}/resume`,
    jsonInit("POST", { stepId, mode }),
  );
}

export function archiveRun(base: string, id: string) {
  return requestJson<Run>(base, `/api/runs/${encodeURIComponent(id)}/archive`, {
    method: "POST",
  });
}

export function executeQuickAction(
  base: string,
  runId: string,
  actionId: string,
  instanceId: string,
  params: Record<string, unknown>,
) {
  return requestJson<Run>(
    base,
    `/api/runs/${encodeURIComponent(runId)}/quick-actions/${encodeURIComponent(actionId)}`,
    jsonInit("POST", { instanceId, params }),
  );
}
