import {
  cleanup,
  effect,
  ErrorBoundary,
  keymap,
  mount,
  network,
  Text,
  View,
  wakeCount,
} from "nsh";
import { Application, isAvailable, Menu, Window } from "nsh/desktop";
import { AppShell } from "./src/components/AppShell";
import { DashboardPage } from "./src/pages/DashboardPage";
import { InstancesPage } from "./src/pages/InstancesPage";
import { PluginsPage } from "./src/pages/PluginsPage";
import { RelaydCompatibilityPage } from "./src/pages/RelaydCompatibilityPage";
import { RunsPage } from "./src/pages/RunsPage";
import { SettingsPage } from "./src/pages/SettingsPage";
import { WorkflowsPage } from "./src/pages/WorkflowsPage";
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
} from "./src/store/app";
import {
  initializeStore,
  onWakeOrReconnect,
  refreshAll,
  relaydCompatibility,
  stopRealtime,
} from "./src/store/connection";
import { Button } from "./src/ui";

function RelayApp() {
  void initializeStore();

  const initialWake = wakeCount();
  let lastWake = initialWake;
  effect(() => {
    const count = wakeCount();
    if (count > lastWake) {
      lastWake = count;
      onWakeOrReconnect();
    }
  });

  let wasOnline = network().online;
  effect(() => {
    const isOnline = network().online;
    if (isOnline && !wasOnline) {
      onWakeOrReconnect();
    }
    wasOnline = isOnline;
  });

  cleanup(() => {
    stopRealtime();
  });

  if (isAvailable) {
    const stopReopen = Application.on("reopen", () => {
      const main = Window.get("main");
      if (main) {
        main.restore();
        main.focus();
      }
    });
    cleanup(stopReopen);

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

  keymap.bind("mod+1", () => navigateTo("dashboard"));
  keymap.bind("mod+2", () => navigateTo("workflows"));
  keymap.bind("mod+3", () => navigateTo("runs"));
  keymap.bind("mod+4", () => navigateTo("instances"));
  keymap.bind("mod+5", () => navigateTo("plugins"));
  keymap.bind("mod+,", openSettings);
  keymap.bind("mod+\\", toggleSidebar);
  keymap.bind("mod+r", () => void refreshAll());
  keymap.bind("mod+n", startCreateWorkflow);
  keymap.bind("mod+shift+n", () => startCreateInstance());

  return (
    <ErrorBoundary
      fallback={(error, reset) => (
        <View class="flex-1 items-center justify-center bg-background p-8 gap-4">
          <Text class="text-base font-semibold text-foreground">
            Something went wrong
          </Text>
          <Text style={{ userSelect: "text" }} class="font-mono text-xs text-muted-foreground">
            {error instanceof Error ? error.message : String(error)}
          </Text>
          <Button variant="default" size="sm" label="Reload UI" onPress={reset} />
        </View>
      )}
    >
      <If
        when={relaydCompatibility() === null}
        else={<RelaydCompatibilityPage />}
      >
        <AppShell>
          <If when={activePage() === "dashboard"}>
            <DashboardPage
              sidebarCollapsed={sidebarCollapsed()}
              onExpandSidebar={toggleSidebar}
            />
          </If>
          <If when={activePage() === "workflows"}>
            <WorkflowsPage
              sidebarCollapsed={sidebarCollapsed()}
              onExpandSidebar={toggleSidebar}
            />
          </If>
          <If when={activePage() === "runs"}>
            <RunsPage
              sidebarCollapsed={sidebarCollapsed()}
              onExpandSidebar={toggleSidebar}
            />
          </If>
          <If when={activePage() === "instances"}>
            <InstancesPage
              sidebarCollapsed={sidebarCollapsed()}
              onExpandSidebar={toggleSidebar}
            />
          </If>
          <If when={activePage() === "plugins"}>
            <PluginsPage
              sidebarCollapsed={sidebarCollapsed()}
              onExpandSidebar={toggleSidebar}
            />
          </If>
          <If when={activePage() === "settings"}>
            <SettingsPage
              sidebarCollapsed={sidebarCollapsed()}
              onExpandSidebar={toggleSidebar}
            />
          </If>
        </AppShell>
      </If>
    </ErrorBoundary>
  );
}

mount(() => (
  <Window
    id="main"
    title="Relay"
    titleBar={{ style: "hidden", height: 44, controlsOffset: { x: 15, y: 15 } }}
    defaultSize={{ width: 1240, height: 820 }}
    minSize={{ width: 920, height: 600 }}
    restoreBounds
  >
    {RelayApp}
  </Window>
));
