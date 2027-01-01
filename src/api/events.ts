import { normalizeBaseUrl, RelayApiError } from "./http";
import type { RelayEvent, WsStatus } from "./types";

export function wsUrlFromBase(baseUrl: string): string {
  const normalized = normalizeBaseUrl(baseUrl);
  if (normalized.startsWith("https://")) {
    return "wss://" + normalized.slice("https://".length) + "/ws";
  }
  return "ws://" + normalized.slice("http://".length) + "/ws";
}

const BACKOFF_STEPS_MS = [1000, 2000, 5000];

export interface EventStreamHandlers {
  onEvent: (event: RelayEvent) => void;
  onStatusChange: (status: WsStatus) => void;
  onUnauthorized?: (source: "http" | "socket") => void;
  prepareConnect?: (reconnecting: boolean) => Promise<string | null>;
}

export function subscribeRelayEvents(
  baseUrl: string,
  handlers: EventStreamHandlers,
): () => void {
  let closed = false;
  let socket: WebSocket | null = null;
  let retryTimer: number | undefined;
  let attempt = 0;
  let connectSeq = 0;

  let wsBaseUrl: string;
  try {
    wsBaseUrl = wsUrlFromBase(baseUrl);
  } catch {
    handlers.onStatusChange("disconnected");
    return () => {};
  }

  const clearTimer = () => {
    if (retryTimer !== undefined) {
      clearTimeout(retryTimer);
      retryTimer = undefined;
    }
  };

  const scheduleReconnect = () => {
    if (closed) return;
    clearTimer();
    const delay =
      BACKOFF_STEPS_MS[Math.min(attempt, BACKOFF_STEPS_MS.length - 1)];
    attempt += 1;
    const timer = setTimeout(() => {
      if (retryTimer !== timer) return;
      retryTimer = undefined;
      void connect();
    }, delay);
    retryTimer = timer;
  };

  const connect = async () => {
    if (closed) return;
    const seq = ++connectSeq;
    handlers.onStatusChange("connecting");
    if (closed || seq !== connectSeq) return;

    let wsUrl = wsBaseUrl;
    if (handlers.prepareConnect) {
      try {
        const ticket = await handlers.prepareConnect(attempt > 0);
        if (closed || seq !== connectSeq) return;
        if (ticket) {
          wsUrl = `${wsBaseUrl}?ticket=${encodeURIComponent(ticket)}`;
        }
      } catch (error) {
        if (closed || seq !== connectSeq) return;
        if (error instanceof RelayApiError && error.status === 401) {
          closed = true;
          handlers.onStatusChange("disconnected");
          handlers.onUnauthorized?.("http");
          return;
        }
        handlers.onStatusChange("disconnected");
        scheduleReconnect();
        return;
      }
    }

    if (closed || seq !== connectSeq) return;
    let ws: WebSocket;
    try {
      ws = new WebSocket(wsUrl);
    } catch {
      handlers.onStatusChange("disconnected");
      scheduleReconnect();
      return;
    }
    socket = ws;

    ws.onopen = () => {
      if (closed || socket !== ws) return;
      attempt = 0;
      handlers.onStatusChange("connected");
    };

    ws.onmessage = (event) => {
      if (closed || socket !== ws) return;
      if (typeof event.data !== "string") return;
      try {
        const parsed = JSON.parse(event.data) as RelayEvent;
        if (parsed && typeof parsed.kind === "string") {
          handlers.onEvent(parsed);
        }
      } catch {
        // Ignore malformed event frames.
      }
    };

    ws.onerror = () => {
      if (closed || socket !== ws) return;
      handlers.onStatusChange("disconnected");
    };

    ws.onclose = (event) => {
      if (closed || socket !== ws) return;
      socket = null;
      if (event.code === 4001) {
        closed = true;
        clearTimer();
        handlers.onStatusChange("disconnected");
        handlers.onUnauthorized?.("socket");
        return;
      }
      handlers.onStatusChange("disconnected");
      scheduleReconnect();
    };
  };

  void connect();

  return () => {
    closed = true;
    connectSeq += 1;
    clearTimer();
    const active = socket;
    socket = null;
    if (active) {
      try {
        active.onopen = null;
        active.onmessage = null;
        active.onerror = null;
        active.onclose = null;
        active.close();
      } catch {
        // Ignore close errors during teardown.
      }
    }
  };
}
