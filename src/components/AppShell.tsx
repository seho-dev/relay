import { platform, Text, View, type JSX } from "nsh";
import { titleBar } from "nsh/desktop";
import type { PageId } from "../api/types";
import {
  activePage,
  navigateTo,
  openSettings,
  sidebarCollapsed,
  toggleSidebar,
} from "../store/app";
import {
  connectionError,
  connectionStatus,
  refreshAll,
  serverUrl,
  wsStatus,
} from "../store/connection";
import { restartRequiredCount } from "../store/plugins";
import { pendingApprovalCount } from "../store/runs";
import { Button, Icon, ToastRegion, type IconName } from "../ui";

interface NavItem {
  id: PageId;
  label: string;
  icon: IconName;
  shortcut: string;
}

const NAV_ITEMS: NavItem[] = [
  { id: "dashboard", label: "Dashboard", icon: "layout-dashboard", shortcut: "⌘1" },
  { id: "workflows", label: "Workflows", icon: "git-branch", shortcut: "⌘2" },
  { id: "runs", label: "Runs", icon: "play-circle", shortcut: "⌘3" },
  { id: "instances", label: "Instances", icon: "plug", shortcut: "⌘4" },
  { id: "plugins", label: "Plugins", icon: "package", shortcut: "⌘5" },
  { id: "settings", label: "Settings", icon: "settings", shortcut: "⌘," },
];

function displayHost(rawUrl: string): string {
  try {
    const parsed = new URL(rawUrl);
    return parsed.host || rawUrl;
  } catch {
    return rawUrl;
  }
}

export function AppShell(props: { children: JSX.Element }) {
  const trafficInset = () => {
    if (platform.os !== "macos") return 12;
    const bar = titleBar();
    return Math.max(bar.left || 76, 76);
  };

  const dotClass = () => {
    const status = connectionStatus();
    if (status === "connected") {
      return wsStatus() === "connected" ? "bg-success" : "bg-warning";
    }
    if (status === "connecting") return "bg-warning";
    return "bg-destructive";
  };

  const connLabel = () => {
    const status = connectionStatus();
    if (status === "connected") return "Connected";
    if (status === "connecting") return "Connecting…";
    return "Offline";
  };

  return (
    <View class="flex-1 flex-row min-h-0 bg-background">
      <If when={!sidebarCollapsed()}>
        <View class="w-56 shrink-0 border-r border-sidebar-border bg-sidebar">
          <View
            desktop={{ windowDrag: true }}
            class="h-11 shrink-0 flex-row items-center justify-end pr-2"
            style={{ paddingLeft: trafficInset() }}
          >
            <View desktop={{ windowDrag: false }}>
              <Button
                variant="ghost"
                size="iconSm"
                accessibilityLabel="Hide sidebar"
                onPress={toggleSidebar}
              >
                <Icon name="panel-left" size={16} color="sidebar-foreground" />
              </Button>
            </View>
          </View>

          <View class="px-3 pb-3 flex-row items-center gap-2">
            <View class="size-6 items-center justify-center rounded-md bg-sidebar-primary">
              <Icon name="layers" size={14} color="sidebar-primary-foreground" />
            </View>
            <Text class="text-sm font-semibold text-sidebar-foreground">
              Relay
            </Text>
          </View>

          <View class="flex-1 px-2 gap-0.5">
            <Each of={NAV_ITEMS} key={(item) => item.id}>
              {(item) => {
                const selected = () => activePage() === item().id;
                const badgeCount = () => {
                  if (item().id === "runs") return pendingApprovalCount();
                  return 0;
                };
                const showRestartDot = () =>
                  item().id === "plugins" && restartRequiredCount() > 0;
                return (
                  <View
                    role="button"
                    accessibilityLabel={item().label}
                    accessibilityState={{ selected: selected() }}
                    onPress={() => navigateTo(item().id)}
                    class={`flex-row items-center justify-between gap-2 rounded-md px-2.5 py-1.5 transition-colors duration-120 motion-reduce:transition-none focus-visible:ring-2 focus-visible:ring-sidebar-ring active:bg-sidebar-accent ${
                      selected()
                        ? "bg-sidebar-accent"
                        : "hover:bg-sidebar-accent/70"
                    }`}
                  >
                    <View class="flex-row items-center gap-2.5 min-w-0 flex-1">
                      <Icon
                        name={item().icon}
                        size={15}
                        color={
                          selected()
                            ? "sidebar-accent-foreground"
                            : "muted-foreground"
                        }
                      />
                      <Text
                        style={{ numberOfLines: 1 }}
                        class={`text-sm ${
                          selected()
                            ? "font-medium text-sidebar-accent-foreground"
                            : "text-sidebar-foreground"
                        }`}
                      >
                        {item().label}
                      </Text>
                    </View>
                    <View class="flex-row items-center gap-1.5 shrink-0">
                      <If when={badgeCount() > 0}>
                        <View class="min-w-5 rounded-full bg-warning-muted px-1.5 py-0.5 items-center justify-center">
                          <Text class="text-xs font-medium text-warning tabular-nums">
                            {String(badgeCount())}
                          </Text>
                        </View>
                      </If>
                      <If when={showRestartDot()}>
                        <View
                          accessibilityLabel="Restart required"
                          class="size-2 rounded-full bg-warning"
                        />
                      </If>
                    </View>
                  </View>
                );
              }}
            </Each>
          </View>

          <View class="border-t border-sidebar-border p-2 gap-1">
            <View
              role="button"
              accessibilityLabel="Connection settings"
              onPress={openSettings}
              class="flex-row items-center justify-between gap-2 rounded-md px-2.5 py-2 transition-colors duration-120 motion-reduce:transition-none focus-visible:ring-2 focus-visible:ring-sidebar-ring hover:bg-sidebar-accent active:bg-sidebar-accent"
            >
              <View class="flex-row items-center gap-2 min-w-0 flex-1">
                <View class={`size-2 rounded-full shrink-0 ${dotClass()}`} />
                <View class="min-w-0 flex-1">
                  <Text
                    style={{ numberOfLines: 1 }}
                    class="text-xs font-medium text-sidebar-foreground"
                  >
                    {connLabel()}
                  </Text>
                  <Text
                    style={{ numberOfLines: 1 }}
                    class="font-mono text-xs text-muted-foreground"
                  >
                    {displayHost(serverUrl())}
                  </Text>
                </View>
              </View>
              <Icon name="chevron-right" size={14} color="muted-foreground" />
            </View>
          </View>
        </View>
      </If>

      <View class="flex-1 min-w-0 min-h-0 bg-background">
        <If when={connectionStatus() === "error" && activePage() !== "settings"}>
          <View class="shrink-0 flex-row items-center justify-between gap-3 border-b border-destructive/30 bg-destructive-muted px-4 py-2">
            <View class="flex-row items-center gap-2 min-w-0 flex-1">
              <Icon name="alert-circle" size={14} color="destructive" />
              <Text
                style={{ numberOfLines: 1 }}
                class="text-xs text-destructive min-w-0 flex-1"
              >
                {`Cannot reach relayd at ${serverUrl()}${connectionError() ? ` — ${connectionError()}` : ""}`}
              </Text>
            </View>
            <View class="flex-row items-center gap-1.5 shrink-0">
              <Button
                variant="outline"
                size="xs"
                label="Retry"
                icon="refresh-cw"
                class="text-foreground"
                onPress={() => void refreshAll()}
              />
              <Button
                variant="ghost"
                size="xs"
                label="Open settings"
                class="text-foreground"
                onPress={openSettings}
              />
            </View>
          </View>
        </If>

        <View class="flex-1 min-h-0">{props.children}</View>
      </View>

      <ToastRegion />
    </View>
  );
}
