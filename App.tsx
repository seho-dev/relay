import {
  cleanup,
  effect,
  ErrorBoundary,
  mount,
  network,
  Text,
  View,
  wakeCount,
} from "nsh";
import { Application, isAvailable, Window } from "nsh/desktop";
import { Head } from "nsh/web";
import { AppShell } from "./src/components/AppShell";
import { AuthGatePage } from "./src/pages/AuthGatePage";
import { DashboardPage } from "./src/pages/DashboardPage";
import { InstancesPage } from "./src/pages/InstancesPage";
import { PluginsPage } from "./src/pages/PluginsPage";
import { RelaydCompatibilityPage } from "./src/pages/RelaydCompatibilityPage";
import { RunsPage } from "./src/pages/RunsPage";
import { SettingsPage } from "./src/pages/SettingsPage";
import { WorkflowsPage } from "./src/pages/WorkflowsPage";
import { bindAppShortcuts } from "./src/shortcuts";
import { activePage, sidebarCollapsed, toggleSidebar } from "./src/store/app";
import {
  authState,
  initializeStore,
  onWakeOrReconnect,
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
  }

  bindAppShortcuts();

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
      <Head title="Relay" />
      <If
        when={relaydCompatibility() === null}
        else={<RelaydCompatibilityPage />}
      >
        <If
          when={authState() !== "locked"}
          else={<AuthGatePage />}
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
