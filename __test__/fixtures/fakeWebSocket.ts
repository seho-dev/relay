// Test-only fake transport for subscribeRelayEvents; installed before App.tsx loads.
import { host } from "nsh";

type SocketEvent = { type: string; data?: string; code?: number; reason?: string; wasClean?: boolean };
type WsCommand = { action: "close"; code?: number };

class FakeWebSocket {
  onopen: ((event: SocketEvent) => void) | null = null;
  onmessage: ((event: SocketEvent) => void) | null = null;
  onerror: ((event: SocketEvent) => void) | null = null;
  onclose: ((event: SocketEvent) => void) | null = null;
  readyState = 0;
  readonly url: string;

  constructor(url: string | URL) {
    this.url = String(url);
    void fetch(`http://127.0.0.1:3000/__ws-open?url=${encodeURIComponent(this.url)}`).catch(() => {});
    setTimeout(() => {
      if (this.readyState !== 0) return;
      this.readyState = 1;
      this.onopen?.({ type: "open" });
      const { wsEvent, wsEventInterval, wsEvents } = host.params as {
        wsEvent?: unknown;
        wsEventInterval?: number;
        wsEvents?: { delay: number; event: unknown }[];
      };
      for (const { delay, event } of wsEvents ?? []) {
        setTimeout(() => this.emit(JSON.stringify(event)), delay);
      }
      if (wsEvent === undefined) return;
      const emit = () => {
        if (this.readyState !== 1) return;
        this.emit(JSON.stringify(wsEvent));
        if (wsEventInterval !== undefined) setTimeout(emit, wsEventInterval);
      };
      setTimeout(emit, 500);
    }, 0);
  }

  send(_data: unknown) {}

  close() {
    this.readyState = 3;
    this.onopen = null;
    this.onmessage = null;
    this.onerror = null;
    this.onclose = null;
  }

  drop(code = 1006) {
    if (this.readyState === 3) return;
    this.readyState = 3;
    const onclose = this.onclose;
    this.onclose = null;
    onclose?.({ type: "close", code, reason: code === 4001 ? "unauthorized" : "", wasClean: code === 4001 });
  }

  emit(text: string) {
    if (this.readyState !== 1) return;
    this.onmessage?.({ type: "message", data: text });
  }
}

const sockets = new Set<FakeWebSocket>();
const ambient = globalThis as { WebSocket?: unknown };
ambient.WebSocket = class extends FakeWebSocket {
  constructor(url: string | URL) {
    super(url);
    sockets.add(this);
  }
};

host.on("ws-test", (payload: unknown) => {
  const cmd = payload as WsCommand;
  if (cmd.action === "close") {
    for (const socket of sockets) {
      if (socket.readyState === 1) socket.drop(cmd.code ?? 1006);
    }
  }
});
