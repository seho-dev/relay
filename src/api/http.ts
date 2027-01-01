import { platform, UrlScheme } from "nsh";

export const DEFAULT_SERVER_URL = "http://127.0.0.1:3000";
export const IS_WEB = platform.os === "web";

export interface HttpSession {
  readonly base: string;
  readonly token: string | null;
}

interface HttpAuthHandlers {
  getSession: () => HttpSession;
  onUnauthorized: () => void;
}

let authHandlers: HttpAuthHandlers | null = null;

export function configureHttpAuth(handlers: HttpAuthHandlers) {
  authHandlers = handlers;
}

export function getDefaultServerUrl(): string {
  if (IS_WEB) {
    const current = UrlScheme.url();
    if (current) {
      try {
        return normalizeBaseUrl(new URL(current).origin);
      } catch {
        // Fall through if the browser URL cannot be parsed.
      }
    }
  }
  return DEFAULT_SERVER_URL;
}

export class RelayApiError extends Error {
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.name = "RelayApiError";
    this.status = status;
  }
}

export function normalizeBaseUrl(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, "");
  if (!trimmed) {
    throw new Error("Enter a relayd URL, such as http://127.0.0.1:3000.");
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new Error("Enter a valid URL starting with http:// or https://.");
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error("Relay daemon URL must use http:// or https://.");
  }
  if (!parsed.hostname) {
    throw new Error("Relay daemon URL must include a host.");
  }
  return parsed.origin + parsed.pathname.replace(/\/+$/, "");
}

function statusFallbackMessage(status: number): string {
  switch (status) {
    case 400:
      return "Bad request (400)";
    case 401:
      return "Authentication required (401)";
    case 403:
      return "Forbidden (403)";
    case 404:
      return "Resource not found (404)";
    case 408:
      return "Request timed out (408)";
    case 409:
      return "Conflict (409)";
    case 413:
      return "Package exceeds the 64 MiB upload limit (413)";
    case 415:
      return "Unsupported media type; expected application/gzip (415)";
    case 429:
      return "Too many requests (429)";
    default:
      return `Request failed with status ${status}`;
  }
}

function buildRequestInit(token: string | null | undefined, init?: RequestInit): RequestInit {
  const headers = new Headers(init?.headers);
  if (!IS_WEB && token && !headers.has("Authorization")) {
    headers.set("Authorization", `Bearer ${token}`);
  }
  return {
    ...init,
    headers,
    ...(headers.has("Authorization") ? { redirect: "error" as const } : {}),
    ...(IS_WEB ? { credentials: "same-origin" as const } : {}),
  };
}

export async function requestJson<T>(
  baseUrl: string,
  path: string,
  init?: RequestInit,
  options?: { skipAuthHandling?: boolean },
): Promise<T> {
  const base = normalizeBaseUrl(baseUrl);
  const handlers = authHandlers;
  const session = handlers?.getSession();
  const assertCurrent = () => {
    init?.signal?.throwIfAborted();
    if (session && (session.base !== base || authHandlers !== handlers || handlers?.getSession() !== session)) {
      throw new Error("The Relay session changed while the request was in progress.");
    }
  };

  assertCurrent();
  const response = await fetch(`${base}${path}`, buildRequestInit(session?.token, init));
  if (!response.ok) {
    const text = (await response.text()).trim();
    assertCurrent();
    if (response.status === 401 && !options?.skipAuthHandling) {
      handlers?.onUnauthorized();
    }
    throw new RelayApiError(
      response.status,
      text || statusFallbackMessage(response.status),
    );
  }
  const data = (await response.json()) as T;
  assertCurrent();
  return data;
}

export function jsonInit(method: string, body: unknown): RequestInit {
  return {
    method,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  };
}
