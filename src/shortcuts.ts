import { effect, keymap } from "nsh";
import { isAvailable, Menu } from "nsh/desktop";
import { IS_WEB } from "./api/http";
import {
  activePage,
  appearance,
  navigateTo,
  openSettings,
  setAppearance,
  sidebarCollapsed,
  startCreateInstance,
  startCreateWorkflow,
  toggleSidebar,
} from "./store/app";
import { refreshAll } from "./store/connection";

export function bindAppShortcuts() {
  if (isAvailable) {
    effect(() => {
      const currentPage = activePage();
      const currentAppearance = appearance();
      const hidden = sidebarCollapsed();

      Menu.setApplicationMenu([
        {
          label: "Relay",
          submenu: [
            { role: "about" },
            { type: "separator" },
            {
              label: "Settings…",
              shortcut: "mod+,",
              onSelect: openSettings,
            },
            { type: "separator" },
            { role: "hide" },
            { role: "hideOthers" },
            { role: "showAll" },
            { type: "separator" },
            { role: "quit" },
          ],
        },
        {
          label: "File",
          submenu: [
            {
              label: "New Workflow",
              shortcut: "mod+n",
              onSelect: startCreateWorkflow,
            },
            {
              label: "New Instance",
              shortcut: "mod+shift+n",
              onSelect: () => startCreateInstance(),
            },
            { type: "separator" },
            {
              label: "Refresh",
              shortcut: "mod+r",
              onSelect: () => void refreshAll(),
            },
          ],
        },
        {
          label: "Edit",
          submenu: [
            { role: "undo" },
            { role: "redo" },
            { type: "separator" },
            { role: "cut" },
            { role: "copy" },
            { role: "paste" },
            { role: "selectAll" },
          ],
        },
        {
          label: "View",
          submenu: [
            {
              label: hidden ? "Show Sidebar" : "Hide Sidebar",
              shortcut: "mod+\\",
              onSelect: toggleSidebar,
            },
            { type: "separator" },
            {
              label: "Appearance",
              submenu: [
                {
                  label: "System",
                  checked: currentAppearance === "system",
                  onSelect: () => void setAppearance("system"),
                },
                {
                  label: "Light",
                  checked: currentAppearance === "light",
                  onSelect: () => void setAppearance("light"),
                },
                {
                  label: "Dark",
                  checked: currentAppearance === "dark",
                  onSelect: () => void setAppearance("dark"),
                },
              ],
            },
            { type: "separator" },
            { role: "toggleFullScreen" },
          ],
        },
        {
          label: "Go",
          submenu: [
            {
              label: "Dashboard",
              shortcut: "mod+1",
              checked: currentPage === "dashboard",
              onSelect: () => navigateTo("dashboard"),
            },
            {
              label: "Workflows",
              shortcut: "mod+2",
              checked: currentPage === "workflows",
              onSelect: () => navigateTo("workflows"),
            },
            {
              label: "Runs",
              shortcut: "mod+3",
              checked: currentPage === "runs",
              onSelect: () => navigateTo("runs"),
            },
            {
              label: "Instances",
              shortcut: "mod+4",
              checked: currentPage === "instances",
              onSelect: () => navigateTo("instances"),
            },
            {
              label: "Plugins",
              shortcut: "mod+5",
              checked: currentPage === "plugins",
              onSelect: () => navigateTo("plugins"),
            },
          ],
        },
        {
          label: "Window",
          submenu: [
            { role: "minimize" },
            { role: "zoom" },
            { type: "separator" },
            { role: "close" },
          ],
        },
      ]);
    });
  }

  if (!IS_WEB) {
    keymap.bind("mod+1", () => navigateTo("dashboard"));
    keymap.bind("mod+2", () => navigateTo("workflows"));
    keymap.bind("mod+3", () => navigateTo("runs"));
    keymap.bind("mod+4", () => navigateTo("instances"));
    keymap.bind("mod+5", () => navigateTo("plugins"));
    keymap.bind("mod+r", () => void refreshAll());
    keymap.bind("mod+n", startCreateWorkflow);
    keymap.bind("mod+shift+n", () => startCreateInstance());
  }
  keymap.bind("mod+,", openSettings);
  keymap.bind("mod+\\", toggleSidebar);
}
