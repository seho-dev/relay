import { batch, signal, Storage, untracked } from "nsh";
import {
  getAuthStatus as requestAuthStatus,
  issueWsTicket,
  loginSession,
  logoutSession,
} from "../api/auth";
import { checkRelaydCompatibility } from "../api/compatibility";
import { subscribeRelayEvents } from "../api/events";
import {
  configureHttpAuth,
  getDefaultServerUrl,
  IS_WEB,
  normalizeBaseUrl,
  RelayApiError,
  type HttpSession,
} from "../api/http";
import { listInstances, listInstanceStates } from "../api/instances";
import { listPluginInstallations, listPlugins, listPluginStates } from "../api/plugins";
import { getRun, listRuns } from "../api/runs";
import type {
  AuthSession,
  AuthStatus,
  ConnectionStatus,
  InstanceState,
  PluginState,
  RelayEvent,
  WsStatus,
} from "../api/types";
import { navigateTo, readSavedAppearance, restoreAppearance, route } from "./app";
import {
  applyInstanceEvent,
  applyListenerHealthEvent,
  replaceInstances,
  replaceInstanceStates,
} from "./instances";
import {
  applyPluginEvent,
  replacePluginInstallations,
  replacePlugins,
  replacePluginStates,
} from "./plugins";
import {
  appendRunLog,
  hydrateRun,
  patchRunFromEvent,
  reconcileRuns,
  replaceRuns,
  runs,
} from "./runs";
import { cleanupToastTimers, dismissToast, toasts } from "./toasts";

const STORAGE_SERVER_URL = "relay.serverUrl";
const STORAGE_AUTH_TOKEN = "relay.authToken";
const VERSION_RETRY_MS = 1000;
type AuthState = "checking" | "authenticated" | "locked";
const _serverUrl = signal(getDefaultServerUrl());
const _connectionStatus = signal<ConnectionStatus>("connecting");
const _connectionError = signal<string | null>(null);
const _relaydCompatibility = signal<{ version: string | null } | null | undefined>(undefined);
const _authRequired = signal(false);
const _authState = signal<AuthState>("checking");
const _wsStatus = signal<WsStatus>("disconnected");
const _loading = signal(false);
const _hasLoaded = signal(false);
const _refreshVersion = signal(0);
const _sessionVersion = signal(0);
let stopWs: (() => void) | null = null;
let wsController: AbortController | undefined;
let session: HttpSession = { base: _serverUrl(), token: null };
let authOperation: {
  controller: AbortController;
  kind: "login" | "logout";
  revoked: boolean;
} | undefined;
let webAuthInFlight = false;
let refreshOnWsOpen = false;
type InstanceEvents = { state?: unknown; health?: unknown };
type RefreshRequest = {
  controller: AbortController;
  pluginEvents?: Map<string, unknown>;
  instanceEvents?: Map<string, InstanceEvents>;
  runEvents?: Map<string, unknown>;
};
let refreshRequest: RefreshRequest | undefined;
let initialization: Promise<void> | undefined;
let versionRetryTimer: number | undefined;
let reconnectRequest: Promise<string | undefined> | undefined;

export const serverUrl = () => _serverUrl();
export const connectionStatus = () => _connectionStatus();
export const connectionError = () => _connectionError();
export const relaydCompatibility = () => _relaydCompatibility();
export const authRequired = () => _authRequired();
export const authState = () => _authState();
export const wsStatus = () => _wsStatus();
export const isLoading = () => _loading();
export const hasLoaded = () => _hasLoaded();
export const refreshVersion = () => _refreshVersion();
export const sessionVersion = () => _sessionVersion();

export function captureSession() {
  const active = session;
  return { base: active.base, isCurrent: () => session === active };
}

function persistSession({ base, token }: HttpSession): Promise<void> {
  if (IS_WEB) return Promise.resolve();
  return (token
    ? Storage.setItem(STORAGE_AUTH_TOKEN, JSON.stringify({ base, token }))
    : Storage.removeItem(STORAGE_AUTH_TOKEN)).catch(() => {});
}

function readToken(saved: string | null, base: string): string | null {
  if (!saved) return null;
  try {
    const data: unknown = JSON.parse(saved);
    if (
      data && typeof data === "object" && "base" in data && data.base === base &&
      "token" in data && typeof data.token === "string" && data.token
    ) {
      return data.token;
    }
  } catch {
    // Legacy bearer strings have no trustworthy server identity.
  }
  return null;
}

function clearSessionData() {
  replaceRuns([]);
  replaceInstances([]);
  replaceInstanceStates([]);
  replacePlugins([]);
  replacePluginStates([]);
  replacePluginInstallations([]);
  _hasLoaded.set(false);
  _sessionVersion.update((version) => version + 1);
  for (const { id } of untracked(toasts)) dismissToast(id);
  const { page, runId, pluginId, create } = untracked(route);
  if (runId || pluginId || create) navigateTo(page);
}

function lockLocalSession(): Promise<void> {
  cancelRefresh();
  initialization = undefined;
  session = { base: session.base, token: null };
  const persisted = persistSession(session);
  batch(() => {
    stopWebSocket();
    clearSessionData();
    _relaydCompatibility.set(null);
    _authRequired.set(true);
    _authState.set("locked");
    _connectionStatus.set("connected");
    _connectionError.set(null);
    _loading.set(false);
  });
  return persisted;
}

function handleUnauthorized() {
  if (!authOperation) void lockLocalSession();
}

configureHttpAuth({
  getSession: () => session,
  onUnauthorized: handleUnauthorized,
});

function isAuthStatus(data: unknown): data is AuthStatus {
  return !!data && typeof data === "object" &&
    "authRequired" in data && typeof data.authRequired === "boolean" &&
    "authenticated" in data && typeof data.authenticated === "boolean";
}

async function getAuthStatus(base: string, signal: AbortSignal): Promise<AuthStatus> {
  try {
    const data = await requestAuthStatus(base, signal);
    if (!isAuthStatus(data)) {
      throw new Error("Invalid response from relayd /api/auth/status.");
    }
    return data;
  } catch (error) {
    if (error instanceof RelayApiError && error.status === 404) {
      return { authRequired: false, authenticated: true };
    }
    throw error;
  }
}

function handleRelayEvent(event: RelayEvent, base: string, signal: AbortSignal) {
  switch (event.kind) {
    case "plugin":
      if (
        typeof event.pluginId === "string" && event.pluginId &&
        typeof (event.data as Partial<PluginState> | null)?.status === "string"
      ) {
        refreshRequest?.pluginEvents?.set(event.pluginId, event.data);
        applyPluginEvent(event.pluginId, event.data);
      }
      return;
    case "instance":
      if (
        typeof event.instanceId === "string" && event.instanceId &&
        typeof (event.data as Partial<InstanceState> | null)?.status === "string"
      ) {
        refreshRequest?.instanceEvents?.set(event.instanceId, { state: event.data });
        applyInstanceEvent(event.instanceId, event.data);
      }
      return;
    case "listener_health":
      if (
        typeof event.instanceId === "string" && event.instanceId &&
        (event.data as Partial<InstanceState> | null)?.listenerHealth
      ) {
        const events = refreshRequest?.instanceEvents;
        events?.set(event.instanceId, { ...events.get(event.instanceId), health: event.data });
        applyListenerHealthEvent(event.instanceId, event.data);
      }
      return;
    case "log": {
      const data = event.data as { index?: unknown; line?: unknown } | null;
      if (
        typeof event.runId === "string" &&
        event.runId &&
        typeof data?.index === "number" && Number.isSafeInteger(data.index) && data.index >= 0 &&
        typeof data.line === "string" && !appendRunLog(event.runId, data.index, data.line)
      ) {
        const events = refreshRequest?.runEvents;
        if (!events) requestRun(event.runId, base, signal);
        else if (!events.has(event.runId)) events.set(event.runId, undefined);
      }
      return;
    }
    case "state":
      if (typeof event.runId === "string" && event.runId) {
        patchRunFromEvent(event.runId, event.data);
        const events = refreshRequest?.runEvents;
        if (events) events.set(event.runId, event.data);
        else requestRun(event.runId, base, signal);
      }
      return;
    case "resync":
      void refreshAll();
  }
}

function requestRun(id: string, base: string, signal: AbortSignal) {
  void hydrateRun(id, () => getRun(base, id, signal), signal);
}

function stopWebSocket() {
  const stop = stopWs;
  stopWs = null;
  const controller = wsController;
  wsController = undefined;
  controller?.abort();
  stop?.();
  _wsStatus.set("disconnected");
}

function startWebSocket(activeSession: HttpSession, requiresAuth: boolean) {
  const { base } = activeSession;
  const controller = new AbortController();
  const { signal } = controller;
  const isCurrent = () => wsController === controller && session === activeSession;
  wsController = controller;
  refreshOnWsOpen = false;
  const stop = subscribeRelayEvents(base, {
    onEvent: (event) => {
      if (isCurrent()) handleRelayEvent(event, base, signal);
    },
    onStatusChange: (status) => batch(() => {
      if (!isCurrent()) return;
      _wsStatus.set(status);
      if (status === "disconnected") refreshOnWsOpen = true;
      else if (status === "connected" && refreshOnWsOpen) {
        refreshOnWsOpen = false;
        void refreshAll();
      }
    }),
    onUnauthorized: (source) => {
      if (!isCurrent()) return;
      if (!authOperation) {
        handleUnauthorized();
        return;
      }
      if (source === "socket" && authOperation.kind === "logout") authOperation.revoked = true;
      stopWebSocket();
    },
    prepareConnect: async (reconnecting) => {
      if (!isCurrent()) return null;
      if (reconnecting) {
        const status = await getAuthStatus(base, signal);
        if (!isCurrent()) return null;
        if (status.authRequired && !status.authenticated) {
          throw new RelayApiError(401, "Authentication required (401)");
        }
        requiresAuth = status.authRequired;
        _authRequired.set(requiresAuth);
      }
      if (!isCurrent() || !requiresAuth || IS_WEB) return null;
      const data = await issueWsTicket(base, signal);
      if (!data || typeof data !== "object" || !("ticket" in data) || typeof data.ticket !== "string" || !data.ticket) {
        throw new Error("Invalid response from relayd /api/ws-ticket.");
      }
      return data.ticket;
    },
  });
  if (isCurrent()) stopWs = stop;
  else stop();
}

function cancelVersionRetry() {
  if (versionRetryTimer === undefined) return;
  clearTimeout(versionRetryTimer);
  versionRetryTimer = undefined;
}

function isRetryableVersionError(error: unknown) {
  if (error instanceof RelayApiError) {
    return [500, 502, 503, 504].includes(error.status);
  }
  return error instanceof TypeError &&
    (!("code" in error) || error.code !== "ERR_ACCESS_DENIED");
}

export function stopRealtime() {
  cancelRefresh();
  cancelAuthOperation();
  session = { base: session.base, token: null };
  initialization = undefined;
  batch(() => {
    stopWebSocket();
    clearSessionData();
    _loading.set(false);
  });
  cleanupToastTimers();
}

function cancelRefresh() {
  cancelVersionRetry();
  const request = refreshRequest;
  refreshRequest = undefined;
  request?.controller.abort();
}

function beginRequest(): RefreshRequest {
  cancelRefresh();
  refreshRequest = { controller: new AbortController() };
  return refreshRequest;
}

function setServerUrl(base: string, token: string | null) {
  session = { base, token };
  stopWebSocket();
  clearSessionData();
  _serverUrl.set(base);
  _relaydCompatibility.set(undefined);
  _authState.set("checking");
  _authRequired.set(false);
  _connectionStatus.set("connecting");
  _connectionError.set(null);
}

export function initializeStore() {
  cancelAuthOperation();
  const request = beginRequest();
  initialization = Promise.resolve().then(() => restoreSettings(request));
  return initialization;
}

async function restoreSettings(request: RefreshRequest) {
  if (request !== refreshRequest) return;
  const [savedUrl, savedToken, savedAppearance] = await Promise.all([
    IS_WEB ? null : Storage.getItem(STORAGE_SERVER_URL).catch(() => null),
    IS_WEB ? null : Storage.getItem(STORAGE_AUTH_TOKEN).catch(() => null),
    readSavedAppearance().catch(() => null),
  ]);
  if (request !== refreshRequest) return;
  let base = getDefaultServerUrl();
  if (savedUrl) {
    try {
      base = normalizeBaseUrl(savedUrl);
    } catch {
      // Ignore an invalid saved URL.
    }
  }
  const token = readToken(savedToken, base);
  if (savedToken !== null && !token) void persistSession({ base, token });
  batch(() => {
    setServerUrl(base, token);
    restoreAppearance(savedAppearance);
  });
  if (request !== refreshRequest) return;
  initialization = undefined;
  await refreshAll();
}

export async function updateServerUrl(rawUrl: string): Promise<void> {
  if (IS_WEB) return;
  if (authOperation) throw new Error("Wait for sign-in or sign-out to finish, then try again.");
  const normalized = normalizeBaseUrl(rawUrl);
  initialization = undefined;
  const { persisted, refreshed } = batch(() => {
    if (normalized === _serverUrl()) stopWebSocket();
    else {
      cancelRefresh();
      setServerUrl(normalized, null);
      void persistSession(session);
    }
    return {
      persisted: Storage.setItem(STORAGE_SERVER_URL, normalized).then(() => true, () => false),
      refreshed: reconnect(),
    };
  });
  const [saved, error] = await Promise.all([persisted, refreshed]);
  if (error) throw new Error(error);
  if (!saved) throw new Error("Could not save the relayd URL on this device.");
}

function reconnect() {
  const request = refreshConnection(false).finally(() => {
    if (reconnectRequest === request) reconnectRequest = undefined;
  });
  reconnectRequest = request;
  return request;
}

function cancelAuthOperation() {
  const operation = authOperation;
  authOperation = undefined;
  operation?.controller.abort();
}

async function runAuthOperation<T>(
  kind: "login" | "logout",
  send: (base: string, signal?: AbortSignal) => Promise<T>,
  apply: (result: T) => Promise<void>,
): Promise<void> {
  if (IS_WEB && webAuthInFlight) {
    throw new Error("Another Relay sign-in or sign-out is already in progress.");
  }
  if (IS_WEB) webAuthInFlight = true;
  cancelAuthOperation();
  cancelRefresh();
  initialization = undefined;
  const activeSession = session;
  const controller = new AbortController();
  const operation = { controller, kind, revoked: false };
  const isCurrent = () => authOperation === operation && session === activeSession;
  authOperation = operation;
  _loading.set(false);

  let result: T;
  try {
    // Do not release the Web guard on abort: the browser may still apply Set-Cookie.
    result = await send(activeSession.base, IS_WEB ? undefined : controller.signal);
  } catch (error) {
    if (isCurrent()) {
      authOperation = undefined;
      if (operation.revoked) {
        await lockLocalSession();
        throw new Error(
          "The Relay session was revoked, but sign-out could not be confirmed. Check your connection and recheck the session.",
          { cause: error },
        );
      }
    }
    throw error;
  } finally {
    if (IS_WEB) webAuthInFlight = false;
  }
  if (!isCurrent()) return;
  authOperation = undefined;
  await apply(result);
}

export function unlockWithPassword(password: string): Promise<void> {
  const signIn = async (base: string, signal?: AbortSignal): Promise<AuthSession> => {
    const data = await loginSession(base, password, signal);
    if (
      !isAuthStatus(data) || !data.authenticated ||
      !("token" in data) || (data.token !== null && (typeof data.token !== "string" || !data.token)) ||
      (!IS_WEB && data.authRequired && !data.token) ||
      !("expiresAt" in data) || (data.expiresAt !== null && typeof data.expiresAt !== "number")
    ) {
      throw new Error("The daemon did not confirm sign-in.");
    }
    return { authRequired: data.authRequired, authenticated: true, token: data.token, expiresAt: data.expiresAt };
  };
  return runAuthOperation("login", signIn, async (auth) => {
    session = { base: session.base, token: IS_WEB ? null : auth.token };
    const persisted = persistSession(session);
    batch(() => {
      stopWebSocket();
      clearSessionData();
      _authRequired.set(auth.authRequired);
      _authState.set("authenticated");
      _connectionError.set(null);
    });
    await Promise.all([persisted, refreshAll()]);
  });
}

export async function lockSession(): Promise<void> {
  if (reconnectRequest) throw new Error("Wait for reconnection to finish, then try again.");
  return runAuthOperation("logout", async (base, signal) => {
    const data = await logoutSession(base, signal);
    if (!data || typeof data !== "object" || !("ok" in data) || data.ok !== true) {
      throw new Error("The daemon did not confirm sign-out.");
    }
  }, lockLocalSession);
}

export async function refreshAll() {
  const pendingReconnect = reconnectRequest;
  if (pendingReconnect) {
    // Socket resyncs and wake events must not cancel an explicit reconnect.
    const activeSession = session;
    await pendingReconnect;
    if (session !== activeSession || reconnectRequest || refreshRequest) return;
  }
  await refreshConnection(false);
}

async function refreshConnection(retryingVersion: boolean): Promise<string | undefined> {
  if (initialization) {
    await initialization;
    return;
  }
  if (authOperation) return;
  const request = beginRequest();
  const { signal } = request.controller;
  const activeSession = session;
  const { base } = activeSession;
  const isCurrent = () => request === refreshRequest && session === activeSession;
  let checkingVersion = true;
  batch(() => {
    _loading.set(true);
    if (!retryingVersion && !_hasLoaded()) _connectionStatus.set("connecting");
  });
  try {
    if (!isCurrent()) return;
    const incompatibility = await checkRelaydCompatibility(base, signal);
    checkingVersion = false;
    if (!isCurrent()) return;
    if (incompatibility) {
      batch(() => {
        _relaydCompatibility.set(incompatibility);
        stopWebSocket();
        _connectionStatus.set("error");
        _connectionError.set(null);
      });
      return;
    }

    const auth = await getAuthStatus(base, signal);
    if (!isCurrent()) return;
    if (auth.authRequired && !auth.authenticated) {
      handleUnauthorized();
      return;
    }

    batch(() => {
      _relaydCompatibility.set(null);
      _authRequired.set(auth.authRequired);
      _authState.set("authenticated");
      if (!stopWs) {
        startWebSocket(activeSession, auth.authRequired);
      }
    });

    const pluginEvents = new Map<string, unknown>();
    const instanceEvents = new Map<string, InstanceEvents>();
    request.pluginEvents = pluginEvents;
    request.instanceEvents = instanceEvents;
    const runEvents = new Map<string, unknown>();
    request.runEvents = runEvents;
    const previousRuns = runs();
    const [
      nextPlugins,
      nextPluginStates,
      nextInstallations,
      nextInstances,
      nextInstanceStates,
      initialRuns,
    ] = await Promise.all([
      listPlugins(base, signal),
      listPluginStates(base, signal).then((states) => {
        // If the snapshot arrived before the first socket opened, resync on open.
        if (isCurrent() && _wsStatus() === "connecting") {
          refreshOnWsOpen = true;
        }
        return states;
      }),
      listPluginInstallations(base, signal),
      listInstances(base, signal),
      listInstanceStates(base, signal),
      listRuns(base, signal),
    ]);
    if (!isCurrent()) return;
    batch(() => {
      request.pluginEvents = undefined;
      request.instanceEvents = undefined;
      replacePlugins(nextPlugins);
      replacePluginStates(nextPluginStates);
      // A snapshot must not roll back plugin events received while it was loading.
      for (const [pluginId, data] of pluginEvents) applyPluginEvent(pluginId, data);
      replacePluginInstallations(nextInstallations);
      replaceInstances(nextInstances);
      replaceInstanceStates(nextInstanceStates);
      for (const [id, { state, health }] of instanceEvents) {
        if (state !== undefined) applyInstanceEvent(id, state);
        if (health !== undefined) applyListenerHealthEvent(id, health);
      }
      reconcileRuns(initialRuns, previousRuns, runEvents);
      _connectionStatus.set("connected");
      _connectionError.set(null);
      _hasLoaded.set(true);
      _refreshVersion.update((version) => version + 1);
    });
  } catch (error) {
    if (!isCurrent()) return;
    if (error instanceof RelayApiError && error.status === 401) {
      handleUnauthorized();
      return;
    }
    const message = error instanceof Error && error.message ? error.message : String(error);
    batch(() => {
      if (_relaydCompatibility() === undefined) _relaydCompatibility.set(null);
      _connectionStatus.set("error");
      _connectionError.set(message);
      if (
        checkingVersion && !stopWs && !_relaydCompatibility() && isRetryableVersionError(error)
      ) {
        const timer = setTimeout(() => {
          if (versionRetryTimer !== timer) return;
          versionRetryTimer = undefined;
          void refreshConnection(true);
        }, VERSION_RETRY_MS);
        versionRetryTimer = timer;
      }
    });
    return message;
  } finally {
    if (isCurrent()) {
      const socketSignal = wsController?.signal;
      refreshRequest = undefined;
      if (socketSignal && request.runEvents) {
        for (const id of request.runEvents.keys()) requestRun(id, base, socketSignal);
      }
      _loading.set(false);
    }
  }
}

export function onWakeOrReconnect() {
  if (authOperation) return;
  batch(() => {
    stopWebSocket();
    void refreshAll();
  });
}
