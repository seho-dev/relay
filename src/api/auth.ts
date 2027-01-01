import { jsonInit, requestJson } from "./http";

export function getAuthStatus(base: string, signal?: AbortSignal): Promise<unknown> {
  return requestJson(base, "/api/auth/status", {
    signal, cache: "no-store", redirect: "error",
  }, { skipAuthHandling: true });
}

export function loginSession(
  base: string,
  password: string,
  signal?: AbortSignal,
): Promise<unknown> {
  return requestJson(
    base,
    "/api/auth/session",
    {
      ...jsonInit("POST", { password }),
      signal,
      cache: "no-store",
      redirect: "error",
    },
    { skipAuthHandling: true },
  );
}

export function logoutSession(base: string, signal?: AbortSignal): Promise<unknown> {
  return requestJson(base, "/api/auth/logout", {
    method: "POST", signal, cache: "no-store", redirect: "error",
  }, { skipAuthHandling: true });
}

export function issueWsTicket(base: string, signal?: AbortSignal): Promise<unknown> {
  return requestJson(base, "/api/ws-ticket", {
    method: "POST", signal, cache: "no-store", redirect: "error",
  }, { skipAuthHandling: true });
}
