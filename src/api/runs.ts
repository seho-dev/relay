import { jsonInit, requestJson } from "./http";
import type { Run, StepStatus } from "./types";

export function runEndedByCondition(run: Run): boolean {
  if (run.status === "filtered") return true;
  if (run.status !== "archived" || run.cursor === 0 || run.cursor !== run.steps.length) return false;
  const result = run.steps[run.cursor - 1];
  const step = run.workflow.steps[run.cursor - 1];
  return result?.status === "skipped" && result.id === step?.id && step.whenFalse === "stop";
}

export function runStepStatus(run: Run, index: number): StepStatus | "not_run" | "pending" | "waiting_approval" {
  const result = run.steps[index];
  if (result) return result.status;
  if (index >= run.cursor && runEndedByCondition(run)) return "not_run";
  return index === run.cursor && run.status === "waiting_approval" ? "waiting_approval" : "pending";
}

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

export function rerunRun(base: string, id: string, stepId: string, expectedExecutionId?: string) {
  return requestJson<Run>(
    base,
    `/api/runs/${encodeURIComponent(id)}/rerun`,
    jsonInit("POST", expectedExecutionId
      ? { stepId, acknowledgeUnknown: true, expectedExecutionId }
      : { stepId }),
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
