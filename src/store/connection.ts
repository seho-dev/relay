import { batch, signal, Storage } from "nsh";
import { subscribeRelayEvents } from "../api/events";
import { DEFAULT_SERVER_URL, normalizeBaseUrl } from "../api/http";
import { listInstances, listInstanceStates } from "../api/instances";
import { listPluginInstallations, listPlugins, listPluginStates } from "../api/plugins";
import { listRuns } from "../api/runs";
import type { ConnectionStatus, RelayEvent, WsStatus } from "../api/types";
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
const _serverUrl = signal(DEFAULT_SERVER_URL);
const _connectionStatus = signal<ConnectionStatus>("connecting");
const _connectionError = signal<string | null>(null);
const _wsStatus = signal<WsStatus>("disconnected");
const _loading = signal(false);
const _hasLoaded = signal(false);
const _refreshVersion = signal(0);
let stopWs: (() => void) | null = null;
let refreshRequest = 0;

export const serverUrl = () => _serverUrl();
export const connectionStatus = () => _connectionStatus();
export const connectionError = () => _connectionError();
export const wsStatus = () => _wsStatus();
export const isLoading = () => _loading();
export const hasLoaded = () => _hasLoaded();
export const refreshVersion = () => _refreshVersion();

function handleRelayEvent(event: RelayEvent) {
  switch (event.kind) {
    case "plugin":
      if (typeof event.pluginId === "string" && event.pluginId) {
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
  if (stopWs) {
    stopWs();
    stopWs = null;
  }
}

function restartWebSocket() {
  stopWebSocket();
  stopWs = subscribeRelayEvents(_serverUrl(), {
    onEvent: handleRelayEvent,
    onStatusChange: (status) => _wsStatus.set(status),
  });
}

export function stopRealtime() {
  stopWebSocket();
  cleanupToastTimers();
}

export async function initializeStore() {
  try {
    const [savedUrl, savedAppearance] = await Promise.all([
      Storage.getItem(STORAGE_SERVER_URL),
      readSavedAppearance(),
    ]);
    if (savedUrl) {
      try {
        _serverUrl.set(normalizeBaseUrl(savedUrl));
      } catch {
        _serverUrl.set(DEFAULT_SERVER_URL);
      }
    }
    restoreAppearance(savedAppearance);
  } catch {
    // Ignore storage read failures on fresh launch.
  }
  restartWebSocket();
  await refreshAll();
}

export async function updateServerUrl(rawUrl: string): Promise<void> {
  const normalized = normalizeBaseUrl(rawUrl);
  _serverUrl.set(normalized);
  try {
    await Storage.setItem(STORAGE_SERVER_URL, normalized);
  } catch {
    // Non-fatal persistence error.
  }
  restartWebSocket();
  await refreshAll();
}

export async function refreshAll() {
  const request = ++refreshRequest;
  const base = _serverUrl();
  _loading.set(true);
  if (!_hasLoaded()) {
    _connectionStatus.set("connecting");
  }
  try {
    const [
      nextPlugins,
      nextPluginStates,
      nextInstallations,
      nextInstances,
      nextInstanceStates,
      nextRuns,
    ] = await Promise.all([
      listPlugins(base),
      listPluginStates(base),
      listPluginInstallations(base),
      listInstances(base),
      listInstanceStates(base),
      listRuns(base),
    ]);
    if (request !== refreshRequest) return;
    batch(() => {
      replacePlugins(nextPlugins);
      replacePluginStates(nextPluginStates);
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
      _connectionStatus.set("error");
      _connectionError.set(
        error instanceof Error && error.message ? error.message : String(error),
      );
    });
  } finally {
    if (request === refreshRequest) {
      _loading.set(false);
    }
  }
}

export function onWakeOrReconnect() {
  restartWebSocket();
  void refreshAll();
}
