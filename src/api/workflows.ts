import { jsonInit, requestJson } from "./http";
import type { Run, Workflow } from "./types";

export function listWorkflows(base: string, signal?: AbortSignal) {
  return requestJson<Workflow[]>(base, "/api/workflows", { signal });
}

export function createWorkflow(
  base: string,
  workflow: Omit<Workflow, "id"> & { id?: string },
) {
  return requestJson<Workflow>(base, "/api/workflows", jsonInit("POST", workflow));
}

export function updateWorkflow(base: string, id: string, workflow: Workflow) {
  return requestJson<Workflow>(
    base,
    `/api/workflows/${encodeURIComponent(id)}`,
    jsonInit("PUT", workflow),
  );
}

export function deleteWorkflow(base: string, id: string) {
  return requestJson<{ ok: boolean }>(
    base,
    `/api/workflows/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
}

export function startWorkflowRun(base: string, id: string, payload: unknown) {
  return requestJson<Run>(
    base,
    `/api/workflows/${encodeURIComponent(id)}/run`,
    jsonInit("POST", payload),
  );
}
