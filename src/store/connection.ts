import { batch, signal, Storage } from "nsh";
import { checkRelaydCompatibility } from "../api/compatibility";
import { subscribeRelayEvents } from "../api/events";
import { DEFAULT_SERVER_URL, normalizeBaseUrl, RelayApiError } from "../api/http";
import { listInstances, listInstanceStates } from "../api/instances";
import { listPluginInstallations, listPlugins, listPluginStates } from "../api/plugins";
import { listRuns } from "../api/runs";
import type { ConnectionStatus, PluginState, RelayEvent, WsStatus } from "../api/types";
import { readSavedAppearance, restoreAppearance } from "./app";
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
import { appendRunLog, replaceRuns, updateRunFromEvent } from "./runs";
import { cleanupToastTimers } from "./toasts";

const STORAGE_SERVER_URL = "relay.serverUrl";
const VERSION_RETRY_MS = 1000;
const _serverUrl = signal(DEFAULT_SERVER_URL);
const _connectionStatus = signal<ConnectionStatus>("connecting");
const _connectionError = signal<string | null>(null);
const _relaydCompatibility = signal<{ version: string | null } | null | undefined>(undefined);
const _wsStatus = signal<WsStatus>("disconnected");
const _loading = signal(false);
const _hasLoaded = signal(false);
const _refreshVersion = signal(0);
let stopWs: (() => void) | null = null;
let refreshOnWsOpen = false;
let refreshRequest: {
  controller: AbortController;
  pluginEvents?: Map<string, unknown>;
} | undefined;
let initialization: Promise<void> | undefined;
let versionRetryTimer: number | undefined;

export const serverUrl = () => _serverUrl();
export const connectionStatus = () => _connectionStatus();
export const connectionError = () => _connectionError();
export const relaydCompatibility = () => _relaydCompatibility();
export const wsStatus = () => _wsStatus();
export const isLoading = () => _loading();
export const hasLoaded = () => _hasLoaded();
export const refreshVersion = () => _refreshVersion();

function handleRelayEvent(event: RelayEvent) {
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
      if (typeof event.instanceId === "string" && event.instanceId) {
        applyInstanceEvent(event.instanceId, event.data);
      }
      return;
    case "listener_health":
      if (typeof event.instanceId === "string" && event.instanceId) {
        applyListenerHealthEvent(event.instanceId, event.data);
      }
      return;
    case "log":
      if (
        typeof event.runId === "string" &&
        event.runId &&
        typeof event.data === "string"
      ) {
        appendRunLog(event.runId, event.data);
      }
      return;
    case "state":
      if (typeof event.runId === "string" && event.runId) {
        void updateRunFromEvent(event.runId, event.data, _serverUrl());
      }
  }
}

function stopWebSocket() {
  const stop = stopWs;
  stopWs = null;
  stop?.();
}

function startWebSocket(base: string) {
  refreshOnWsOpen = false;
  stopWs = subscribeRelayEvents(base, {
    onEvent: handleRelayEvent,
    onStatusChange: (status) => batch(() => {
      _wsStatus.set(status);
      if (status === "disconnected") refreshOnWsOpen = true;
      else if (status === "connected" && refreshOnWsOpen) {
        refreshOnWsOpen = false;
        void refreshAll();
      }
    }),
  });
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
  cancelVersionRetry();
  refreshRequest?.controller.abort();
  refreshRequest = undefined;
  initialization = undefined;
  batch(() => {
    stopWebSocket();
    _loading.set(false);
  });
  cleanupToastTimers();
}

function beginRequest() {
  cancelVersionRetry();
  refreshRequest?.controller.abort();
  refreshRequest = { controller: new AbortController() };
  return refreshRequest;
}

function setServerUrl(base: string) {
  if (base === _serverUrl()) return;
  stopWebSocket();
  _serverUrl.set(base);
  _relaydCompatibility.set(undefined);
  _connectionStatus.set("connecting");
  _connectionError.set(null);
  _hasLoaded.set(false);
}

export function initializeStore() {
  const request = beginRequest();
  initialization = Promise.resolve().then(() => restoreSettings(request));
  return initialization;
}

async function restoreSettings(request: ReturnType<typeof beginRequest>) {
  if (request !== refreshRequest) return;
  try {
    const [savedUrl, savedAppearance] = await Promise.all([
      Storage.getItem(STORAGE_SERVER_URL),
      readSavedAppearance(),
    ]);
    if (request !== refreshRequest) return;
    batch(() => {
      if (savedUrl) {
        try {
          setServerUrl(normalizeBaseUrl(savedUrl));
        } catch {
          setServerUrl(DEFAULT_SERVER_URL);
        }
      }
      restoreAppearance(savedAppearance);
    });
  } catch {
    // Ignore storage read failures on fresh launch.
  }
  if (request !== refreshRequest) return;
  initialization = undefined;
  await refreshAll();
}

export async function updateServerUrl(rawUrl: string): Promise<void> {
  const normalized = normalizeBaseUrl(rawUrl);
  initialization = undefined;
  const refreshed = batch(() => {
    if (normalized === _serverUrl()) stopWebSocket();
    else setServerUrl(normalized);
    return refreshAll();
  });
  try {
    await Storage.setItem(STORAGE_SERVER_URL, normalized);
  } catch {
    // Non-fatal persistence error.
  }
  await refreshed;
}

export function refreshAll() {
  return refreshConnection(false);
}

async function refreshConnection(retryingVersion: boolean) {
  if (initialization) return initialization;
  const request = beginRequest();
  const { signal } = request.controller;
  const base = _serverUrl();
  let checkingVersion = true;
  batch(() => {
    _loading.set(true);
    if (!retryingVersion && !_hasLoaded()) _connectionStatus.set("connecting");
  });
  try {
    if (request !== refreshRequest) return;
    const incompatibility = await checkRelaydCompatibility(base, signal);
    checkingVersion = false;
    if (request !== refreshRequest) return;
    batch(() => {
      _relaydCompatibility.set(incompatibility);
      if (incompatibility) {
        stopWebSocket();
        _connectionStatus.set("error");
        _connectionError.set(null);
      } else if (!stopWs) {
        startWebSocket(base);
      }
    });
    if (incompatibility || request !== refreshRequest) return;

    const pluginEvents = new Map<string, unknown>();
    request.pluginEvents = pluginEvents;
    const [
      nextPlugins,
      nextPluginStates,
      nextInstallations,
      nextInstances,
      nextInstanceStates,
      nextRuns,
    ] = await Promise.all([
      listPlugins(base, signal),
      listPluginStates(base, signal).then((states) => {
        // If the snapshot arrived before the first socket opened, resync on open.
        if (request === refreshRequest && _wsStatus() === "connecting") {
          refreshOnWsOpen = true;
        }
        return states;
      }),
      listPluginInstallations(base, signal),
      listInstances(base, signal),
      listInstanceStates(base, signal),
      listRuns(base, signal),
    ]);
    if (request !== refreshRequest) return;
    batch(() => {
      replacePlugins(nextPlugins);
      replacePluginStates(nextPluginStates);
      // A snapshot must not roll back plugin events received while it was loading.
      for (const [pluginId, data] of pluginEvents) applyPluginEvent(pluginId, data);
      replacePluginInstallations(nextInstallations);
      replaceInstances(nextInstances);
      replaceInstanceStates(nextInstanceStates);
      replaceRuns(nextRuns);
      _connectionStatus.set("connected");
      _connectionError.set(null);
      _hasLoaded.set(true);
      _refreshVersion.update((version) => version + 1);
    });
  } catch (error) {
    if (request !== refreshRequest) return;
    batch(() => {
      if (_relaydCompatibility() === undefined) _relaydCompatibility.set(null);
      _connectionStatus.set("error");
      _connectionError.set(
        error instanceof Error && error.message ? error.message : String(error),
      );
      if (
        checkingVersion && !stopWs && !_relaydCompatibility() && isRetryableVersionError(error)
      ) {
        versionRetryTimer = setTimeout(() => void refreshConnection(true), VERSION_RETRY_MS);
      }
    });
  } finally {
    if (request === refreshRequest) {
      refreshRequest = undefined;
      _loading.set(false);
    }
  }
}

export function onWakeOrReconnect() {
  batch(() => {
    stopWebSocket();
    void refreshAll();
  });
}
