import { computed, signal } from "nsh";
import type { PluginInstallation, PluginManifest, PluginState } from "../api/types";

const _plugins = signal<PluginManifest[]>([]);
const _pluginStates = signal<PluginState[]>([]);
const _pluginInstallations = signal<PluginInstallation[]>([]);

export const plugins = () => _plugins();
export const pluginStates = () => _pluginStates();
export const pluginInstallations = () => _pluginInstallations();

export const pluginMap = computed(() => {
  const map = new Map<string, PluginManifest>();
  for (const plugin of _plugins()) {
    map.set(plugin.id, plugin);
  }
  return map;
});

export const restartRequiredInstallations = computed(() =>
  _pluginInstallations().filter((i) => i.restartRequired || i.pendingRemoval),
);

export const restartRequiredCount = computed(
  () => restartRequiredInstallations().length,
);

export function replacePlugins(list: PluginManifest[]) {
  _plugins.set(list);
}

export function replacePluginInstallations(list: PluginInstallation[]) {
  _pluginInstallations.set(list);
}

export function replacePluginStates(states: PluginState[]) {
  _pluginStates.set(states);
}

export function applyPluginEvent(pluginId: string, data: unknown) {
  const next = data as PluginState;
  if (!next || typeof next.status !== "string") return;

  _pluginStates.update((list) => {
    const idx = list.findIndex((state) => state.pluginId === pluginId);
    const record: PluginState = {
      pluginId,
      status: next.status,
      lastError: next.lastError ?? null,
    };
    if (idx === -1) {
      return [...list, record].sort((a, b) =>
        a.pluginId.localeCompare(b.pluginId),
      );
    }
    return list.map((item, i) => (i === idx ? record : item));
  });
}
