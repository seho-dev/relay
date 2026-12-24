import { computed, setColorScheme, signal, Storage } from "nsh";
import type { AppearanceMode, PageId } from "../api/types";
import { animateNextLayout, MOTION } from "../ui/motion";

type RouteParams = { runId?: string; pluginId?: string; create?: boolean };

const STORAGE_APPEARANCE = "relay.appearance";
const _route = signal<{ page: PageId } & RouteParams>({ page: "dashboard" });
const _appearance = signal<AppearanceMode>("system");
const _sidebarCollapsed = signal(false);

export const route = () => _route();
export const activePage = computed(() => route().page);
export const appearance = () => _appearance();
export const sidebarCollapsed = () => _sidebarCollapsed();

export function navigateTo(page: PageId, params?: RouteParams) {
  _route.set({ page, ...params });
}

export function openSettings() {
  navigateTo("settings");
}

export function startCreateInstance(pluginId?: string) {
  navigateTo("instances", {
    create: true,
    ...(pluginId === undefined ? {} : { pluginId }),
  });
}

export function startCreateWorkflow() {
  navigateTo("workflows", { create: true });
}

export function toggleSidebar() {
  animateNextLayout(MOTION.base);
  _sidebarCollapsed.update((v) => !v);
}

export function readSavedAppearance() {
  return Storage.getItem(STORAGE_APPEARANCE);
}

function applyAppearance(mode: AppearanceMode) {
  _appearance.set(mode);
  setColorScheme(mode);
}

export function restoreAppearance(saved: unknown) {
  if (saved === "system" || saved === "light" || saved === "dark") {
    applyAppearance(saved);
  }
}

export async function setAppearance(mode: AppearanceMode) {
  applyAppearance(mode);
  try {
    await Storage.setItem(STORAGE_APPEARANCE, mode);
  } catch {
    // Non-fatal preference save failure.
  }
}
