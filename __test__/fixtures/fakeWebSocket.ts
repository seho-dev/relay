// Test-only fake transport for subscribeRelayEvents; installed before App.tsx loads.
import { host } from "nsh";

type SocketEvent = { type: string; data?: string; code?: number; reason?: string; wasClean?: boolean };
type WsCommand = { action: "close" };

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
      const event = (host.params as { wsEvent?: unknown }).wsEvent;
      if (event !== undefined) {
        setTimeout(() => this.emit(JSON.stringify(event)), 500);
      }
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

  drop() {
    if (this.readyState === 3) return;
    this.readyState = 3;
    const onclose = this.onclose;
    this.onclose = null;
    onclose?.({ type: "close", code: 1006, reason: "", wasClean: false });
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
      if (socket.readyState === 1) socket.drop();
    }
  }
});
