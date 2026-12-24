import { cleanup, Scroll, signal, Text, View } from "nsh";
import { DEFAULT_SERVER_URL } from "../api/http";
import type { AppearanceMode } from "../api/types";
import { appearance, setAppearance } from "../store/app";
import {
  connectionError,
  connectionStatus,
  serverUrl,
  updateServerUrl,
  wsStatus,
} from "../store/connection";
import {
  Alert,
  AlertDescription,
  Badge,
  Button,
  Icon,
  Input,
  PageHeader,
  SectionCard,
  ToggleGroup,
  ToggleGroupItem,
  type IconName,
} from "../ui";

const APPEARANCE_OPTIONS: {
  value: AppearanceMode;
  label: string;
  icon: IconName;
}[] = [
  { value: "system", label: "System", icon: "monitor" },
  { value: "light", label: "Light", icon: "sun" },
  { value: "dark", label: "Dark", icon: "moon" },
];

export function SettingsPage(props: {
  sidebarCollapsed: boolean;
  onExpandSidebar: () => void;
}) {
  const urlDraft = signal<string | null>(null);
  const urlValue = () => urlDraft() ?? serverUrl();
  const urlError = signal<string | null>(null);
  const saving = signal(false);
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const saveConnection = async (url: string) => {
    if (saving()) return;
    saving.set(true);
    urlError.set(null);
    try {
      await updateServerUrl(url);
      if (!disposed) urlDraft.set(null);
    } catch (error) {
      if (!disposed) {
        urlError.set(error instanceof Error ? error.message : String(error));
      }
    } finally {
      if (!disposed) saving.set(false);
    }
  };

  const statusBadge = () => {
    const status = connectionStatus();
    if (saving() || status === "connecting") {
      return <Badge label="Connecting…" variant="outline" />;
    }
    if (status === "connected") {
      return (
        <Badge label={`HTTP connected · WS ${wsStatus()}`} variant="secondary" />
      );
    }
    return <Badge label="Disconnected" variant="destructive" />;
  };

  return (
    <View class="flex-1 min-h-0 bg-background">
      <PageHeader
        title="Settings"
        sidebarCollapsed={props.sidebarCollapsed}
        onExpandSidebar={props.onExpandSidebar}
      />

      <Scroll class="flex-1" contentClass="p-6">
        <View class="gap-5">
          <SectionCard
            title="Connection"
            description="Connect to an already-running relayd server over HTTP and WebSocket."
            headerRight={statusBadge()}
          >
            <View class="gap-1.5">
              <Text class="text-xs font-medium text-foreground">
                Relay daemon URL
              </Text>
              <Input
                type="url"
                value={urlValue()}
                placeholder={DEFAULT_SERVER_URL}
                invalid={Boolean(urlError())}
                readonly={saving()}
                accessibilityLabel="Relay daemon URL"
                class="font-mono text-foreground motion-reduce:transition-none"
                onChange={({ value }) => urlDraft.set(value)}
                onSubmit={({ value }) => void saveConnection(value)}
              />
              <If when={urlError()}>
                <Text
                  class="text-xs text-destructive"
                  accessibilityLiveRegion="polite"
                >
                  {urlError()}
                </Text>
              </If>
            </View>
            <If when={!saving() && !urlError() && connectionError()}>
              <Alert variant="destructive" icon="circle-alert">
                <AlertDescription description={connectionError()} />
              </Alert>
            </If>
            <View class="flex-row items-center gap-2">
              <Button
                variant="default"
                size="sm"
                label={saving() ? "Connecting…" : "Save and reconnect"}
                disabled={saving()}
                class="motion-reduce:transition-none active:bg-primary/80"
                onPress={() => void saveConnection(urlValue())}
              />
              <Button
                variant="outline"
                size="sm"
                label="Reset default"
                disabled={saving()}
                class="text-foreground motion-reduce:transition-none active:bg-accent"
                onPress={() => void saveConnection(DEFAULT_SERVER_URL)}
              />
            </View>
          </SectionCard>

          <SectionCard title="Appearance" description="Choose how Relay looks.">
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              value={[appearance()]}
              onValueChange={({ value }) => {
                const option = APPEARANCE_OPTIONS.find(
                  (option) => option.value === value[0],
                );
                if (option) void setAppearance(option.value);
              }}
            >
              <Each of={APPEARANCE_OPTIONS} key={(option) => option.value}>
                {(option, index) => {
                  const selected = () => appearance() === option().value;
                  // Joined items share one seam; give it to the selected item.
                  return (
                    <ToggleGroupItem
                      value={option().value}
                      accessibilityLabel={`${option().label} appearance`}
                      class={`transition-colors duration-180 motion-reduce:transition-none aria-pressed:border-l aria-pressed:border-primary aria-pressed:bg-primary/10 active:bg-muted ${
                        APPEARANCE_OPTIONS[index() + 1]?.value === appearance()
                          ? "border-r-0"
                          : ""
                      }`}
                    >
                      <View class="flex-row items-center gap-1.5">
                        <Icon
                          name={option().icon}
                          size={14}
                          color={selected() ? "primary" : "muted-foreground"}
                        />
                        <Text
                          class={`text-sm text-foreground ${selected() ? "font-semibold" : "font-medium"}`}
                        >
                          {option().label}
                        </Text>
                      </View>
                    </ToggleGroupItem>
                  );
                }}
              </Each>
            </ToggleGroup>
          </SectionCard>
        </View>
      </Scroll>
    </View>
  );
}
