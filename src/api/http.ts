export const DEFAULT_SERVER_URL = "http://127.0.0.1:3000";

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
      return "Another plugin upload is already in progress (429)";
    default:
      return `Request failed with status ${status}`;
  }
}

export async function requestJson<T>(
  baseUrl: string,
  path: string,
  init?: RequestInit,
): Promise<T> {
  const url = `${baseUrl}${path}`;
  const response = await fetch(url, init);
  if (!response.ok) {
    const text = (await response.text()).trim();
    throw new RelayApiError(
      response.status,
      text || statusFallbackMessage(response.status),
    );
  }
  return (await response.json()) as T;
}

export function jsonInit(method: string, body: unknown): RequestInit {
  return {
    method,
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  };
}
