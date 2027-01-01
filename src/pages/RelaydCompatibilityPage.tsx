import { Text, View } from "nsh";
import { RELAYD_VERSION_REQUIREMENT } from "../api/compatibility";
import { IS_WEB } from "../api/http";
import { changingServer, ServerAddressForm } from "../components/ServerAddressForm";
import {
  connectionError,
  isLoading,
  refreshAll,
  relaydCompatibility,
} from "../store/connection";
import { Button, Icon, ToastRegion } from "../ui";

const CHECKING_LABEL = "Checking relayd compatibility…";

export function RelaydCompatibilityPage() {
  const status = () => {
    if (isLoading()) return CHECKING_LABEL;
    if (connectionError()) return "Couldn’t check relayd. Make sure it’s running.";
    return "";
  };

  return (
    <View class="flex-1 bg-background">
      <View desktop={{ windowDrag: true }} class="h-11 shrink-0" />
      <View class="flex-1 items-center justify-center px-8 pb-11">
        <If
          when={relaydCompatibility()}
          else={
            <Text
              accessibilityLiveRegion="polite"
              class="text-sm text-muted-foreground text-center"
            >
              {CHECKING_LABEL}
            </Text>
          }
        >
          {(mismatch) => (
            <View class="w-full max-w-sm items-center gap-6">
              <View class="items-center gap-3">
                <View class="size-11 items-center justify-center rounded-xl bg-warning-muted">
                  <Icon name="alert-triangle" size={20} color="warning" />
                </View>
                <View class="items-center gap-2">
                  <Text
                    role="header"
                    accessibilityLevel={1}
                    class="text-xl font-semibold text-foreground text-center"
                  >
                    Incompatible relayd version
                  </Text>
                  <Text class="text-sm text-foreground text-center">
                    {IS_WEB
                      ? "Reload after the server operator installs a compatible Web bundle or daemon."
                      : "Use a compatible Relay app or daemon version, then try again."}
                  </Text>
                </View>
              </View>

              <View class="w-full gap-2 rounded-lg border border-border bg-card px-4 py-3">
                <View class="flex-row items-baseline justify-between gap-4">
                  <Text class="text-sm text-muted-foreground">Last detected version</Text>
                  <Text class="min-w-0 shrink text-sm text-card-foreground text-right tabular-nums">
                    {mismatch().version ?? "Not reported"}
                  </Text>
                </View>
                <View class="flex-row items-baseline justify-between gap-4">
                  <Text class="text-sm text-muted-foreground">Required version</Text>
                  <Text class="min-w-0 shrink text-sm text-card-foreground text-right tabular-nums">
                    {RELAYD_VERSION_REQUIREMENT}
                  </Text>
                </View>
              </View>

              <View class="w-full items-center gap-2">
                <Button
                  variant="secondary"
                  label="Retry"
                  disabled={isLoading() || changingServer()}
                  class="transition-colors duration-120 motion-reduce:transition-none focus-visible:ring-ring hover:bg-foreground/15 active:bg-foreground/20"
                  onPress={() => void refreshAll()}
                />
                <ServerAddressForm disclose centerTrigger disabled={isLoading()} />
                <Text
                  accessibilityLiveRegion="polite"
                  class="min-h-10 text-sm text-muted-foreground text-center"
                >
                  {status()}
                </Text>
              </View>
            </View>
          )}
        </If>
      </View>
      <ToastRegion />
    </View>
  );
}
