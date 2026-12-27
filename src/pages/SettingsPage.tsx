import { batch, cleanup, Scroll, signal, Text, View } from "nsh";
import { DEFAULT_SERVER_URL, RelayApiError } from "../api/http";
import { setProxyAddress } from "../api/proxy";
import type { AppearanceMode } from "../api/types";
import { ProxySettingsStatus } from "../components/ProxySettingsStatus";
import { appearance, setAppearance } from "../store/app";
import {
  connectionError,
  connectionStatus,
  serverUrl,
  updateServerUrl,
  wsStatus,
} from "../store/connection";
import { createProxySettings } from "../store/proxy";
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

function RelayProxySettings() {
  const proxy = createProxySettings();
  const draft = signal<{ base: string; value: string } | null>(null);
  const result = signal<({ base: string } & (
    { kind: "invalid" } | { kind: "saved" } |
    { kind: "unconfirmed"; requestedAddress: string | null; rejectedAddress: boolean }
  )) | null>(null);
  const saving = signal(false);
  let disposed = false;
  cleanup(() => { disposed = true; });

  const value = () => {
    const edit = draft();
    return edit?.base === serverUrl() ? edit.value : proxy.current()?.url ?? "";
  };
  const addressError = "Could not save proxy address: Enter an HTTP or HTTPS address with only a host and optional port.";
  const currentFeedback = () => {
    const write = result();
    if (write?.base !== serverUrl()) return null;
    if (write.kind === "saved") return { message: "Proxy saved. Restart relayd to apply changes." };
    if (write.kind === "invalid") return { message: addressError, invalid: true };
    if (proxy.current()?.url === write.requestedAddress) {
      return { message: "Save not confirmed. relayd reports the requested proxy address. Verify after restarting relayd." };
    }
    if (write.rejectedAddress) return { message: addressError, invalid: true };
    return { message: "Save not confirmed. Your edit is still a draft. Try again." };
  };
  const save = async (raw: string) => {
    const address = raw.trim() || null;
    const current = proxy.current();
    if (saving() || !current || address === current.url) return;
    const base = serverUrl();
    if (address && !/^https?:\/\/[^/?#@\s\\]+\/?$/i.test(address)) {
      result.set({ base, kind: "invalid" });
      return;
    }
    saving.set(true);
    result.set(null);
    try {
      const write = await proxy.save((base) => setProxyAddress(base, address));
      if (!write || disposed || serverUrl() !== base) return;
      batch(() => {
        if (write.kind === "saved" || proxy.current()?.url === address) {
          draft.set(null);
        }
        result.set(write.kind === "saved" ? { base, kind: "saved" } : {
          base, kind: "unconfirmed", requestedAddress: address,
          rejectedAddress: write.error instanceof RelayApiError && write.error.status === 400,
        });
      });
    } finally {
      if (!disposed) saving.set(false);
    }
  };

  return (
    <SectionCard
      title="Relay proxy"
      description="Set the proxy for plugins that opt in. Relay does not read macOS proxy settings."
    >
      <If
        when={proxy.current()}
        else={<ProxySettingsStatus error={proxy.loadError()} onRetry={proxy.retry} />}
      >
        <View class="gap-1.5">
          <Text class="text-xs font-medium text-foreground">Proxy address</Text>
          <Input
            testID="proxy-address"
            type="url"
            value={value()}
            placeholder="http://127.0.0.1:8080"
            accessibilityLabel="Proxy address"
            class="font-mono motion-reduce:transition-none"
            invalid={Boolean(currentFeedback()?.invalid)}
            readonly={saving()}
            onChange={({ value }) => {
              draft.set({ base: serverUrl(), value });
              result.set(null);
            }}
            onSubmit={({ value }) => void save(value)}
          />
          <Text class="text-xs text-muted-foreground">
            Enter an HTTP or HTTPS address, or leave blank to clear it.
          </Text>
          <If when={currentFeedback()?.invalid}>
            <Text class="text-xs text-destructive" accessibilityLiveRegion="polite">
              {currentFeedback()?.message}
            </Text>
          </If>
        </View>
        <View class="flex-row items-center gap-3">
          <Button
            testID="save-proxy"
            variant="default"
            size="sm"
            label={saving() ? "Saving proxy…" : "Save proxy"}
            disabled={saving() || (value().trim() || null) === proxy.current()?.url}
            class="motion-reduce:transition-none active:bg-primary/80"
            onPress={() => void save(value())}
          />
          <Text class="min-w-0 flex-1 text-xs text-muted-foreground" accessibilityLiveRegion="polite">
            {(!currentFeedback()?.invalid && currentFeedback()?.message) || "Restart relayd after saving."}
          </Text>
        </View>
      </If>
    </SectionCard>
  );
}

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

          <RelayProxySettings />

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
