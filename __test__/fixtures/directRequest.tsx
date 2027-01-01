// Direct requestJson check for stale-origin token isolation and 401 handling.
import { mount, signal, Text } from "nsh";
import { configureHttpAuth, requestJson, type HttpSession } from "../../src/api/http";

const result = signal("running");
let session: HttpSession = { base: "http://127.0.0.1:3000", token: "old-token" };
let unauthorizedCalls = 0;
configureHttpAuth({
  getSession: () => session,
  onUnauthorized: () => {
    unauthorizedCalls += 1;
  },
});

type Call = {
  url: string;
  authorization: string | null;
  resolve: (response: Response) => void;
};
const calls: Call[] = [];
globalThis.fetch = ((input: string | URL, init?: RequestInit) => {
  const headers = new Headers(init?.headers);
  return new Promise<Response>((resolve) => {
    calls.push({
      url: String(input),
      authorization: headers.get("Authorization"),
      resolve,
    });
  });
}) as typeof fetch;

function jsonResponse(body: unknown, status = 200): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    text: async () => JSON.stringify(body),
    json: async () => body,
  } as unknown as Response;
}

function track<T>(promise: Promise<T>): Promise<T> {
  void promise.catch(() => {});
  return promise;
}

async function check() {
  const staleOldOrigin = track(requestJson("http://127.0.0.1:3000", "/api/plugins"));
  session = { base: "http://127.0.0.1:4100", token: "new-token" };
  const freshNewOrigin = track(requestJson("http://127.0.0.1:4100", "/api/plugins"));
  const oldOriginWithNewSession = track(requestJson("http://127.0.0.1:3000", "/api/plugins"));
  const staleSameOrigin = track(requestJson("http://127.0.0.1:4100", "/api/plugins"));

  if (calls.length !== 3) {
    result.set(`FAIL: expected 3 calls before switch, got ${calls.length}: ${calls.map((c) => c.url).join(" | ")}`);
    return;
  }
  calls[1].resolve(jsonResponse([]));
  await freshNewOrigin;

  session = { base: "http://127.0.0.1:4100", token: "newer-token" };
  const freshSameOrigin = track(requestJson("http://127.0.0.1:4100", "/api/config"));
  calls[3].resolve(jsonResponse({}));
  await freshSameOrigin;

  calls[0].resolve(jsonResponse("Unauthorized", 401));
  calls[2].resolve(jsonResponse("Unauthorized", 401));
  const stale = await Promise.allSettled([
    staleOldOrigin,
    oldOriginWithNewSession,
    staleSameOrigin,
  ]);

  const checks: [string, boolean][] = [
    ["old-origin URL", calls[0].url === "http://127.0.0.1:3000/api/plugins"],
    ["stale call keeps old token", calls[0].authorization === "Bearer old-token"],
    ["new-origin call sends new token", calls[1].authorization === "Bearer new-token"],
    ["old-origin call with new session sends no request or token", !calls.slice(1).some((call) => call.url.startsWith("http://127.0.0.1:3000/"))],
    ["stale same-origin call keeps old token", calls[2].authorization === "Bearer new-token"],
    ["fresh call sends current token", calls[3].authorization === "Bearer newer-token"],
    ["stale 401s reject", stale.every((outcome) => outcome.status === "rejected")],
    ["stale 401s never lock new session", unauthorizedCalls === 0],
  ];
  const failed = checks.filter(([, ok]) => !ok).map(([name]) => name);
  result.set(failed.length === 0 ? "PASS" : `FAIL: ${failed.join(", ")}`);
}

void check().catch((error) => result.set(`FAIL: ${String(error)}`));

export function DirectRequestHarness() {
  return <Text>{result()}</Text>;
}

mount(() => <DirectRequestHarness />);
