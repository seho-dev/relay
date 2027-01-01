import { cleanup, signal, Text, View } from "nsh";
import { IS_WEB, RelayApiError } from "../api/http";
import { changingServer, ServerAddressForm } from "../components/ServerAddressForm";
import { serverUrl, unlockWithPassword } from "../store/connection";
import { Button, Icon, Input, ToastRegion } from "../ui";

export function AuthGatePage() {
  const password = signal("");
  const reveal = signal(false);
  const submitting = signal(false);
  const error = signal<string | null>(null);
  const busy = () => submitting() || changingServer();
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const submit = async (value: string) => {
    if (busy()) return;
    if (!value) {
      error.set("Enter the access password to continue.");
      return;
    }
    submitting.set(true);
    error.set(null);
    try {
      await unlockWithPassword(value);
      if (!disposed) password.set("");
    } catch (err) {
      if (!disposed) {
        if (err instanceof RelayApiError && err.status === 401) {
          error.set("Incorrect password. Try again.");
        } else if (err instanceof RelayApiError && err.status === 429) {
          error.set("Too many failed attempts. Wait a minute and try again.");
        } else {
          error.set(err instanceof Error ? err.message : String(err));
        }
      }
    } finally {
      if (!disposed) submitting.set(false);
    }
  };

  return (
    <View class="flex-1 bg-background">
      <View desktop={{ windowDrag: true }} class="h-11 shrink-0" />
      <View class="flex-1 items-center justify-center px-8 pb-11">
        <View class="w-full max-w-sm items-center gap-6">
          <View class="items-center gap-3">
            <View class="size-11 items-center justify-center rounded-xl bg-muted">
              <Icon name="lock" size={20} color="foreground" />
            </View>
            <View class="items-center gap-1.5">
              <Text
                role="header"
                accessibilityLevel={1}
                class="text-xl font-semibold text-foreground text-center"
              >
                Unlock Relay
              </Text>
              <Text class="text-sm text-muted-foreground text-center">
                Enter the access password configured for this relayd instance.
              </Text>
              <If when={!IS_WEB}>
                <Text class="text-xs text-muted-foreground text-center">
                  {`Server: ${serverUrl()}`}
                </Text>
              </If>
            </View>
          </View>

          <View class="w-full gap-3 rounded-(--radius) border border-border bg-card p-5">
            <View class="gap-1.5">
              <Text class="text-xs font-medium text-card-foreground">
                Access password
              </Text>
              <View class="flex-row items-center gap-2">
                <View class="flex-1 min-w-0">
                  <Input
                    testID="auth-password"
                    type={reveal() ? "text" : "password"}
                    value={password()}
                    placeholder="Enter password"
                    accessibilityLabel="Access password"
                    invalid={Boolean(error())}
                    readonly={busy()}
                    class="motion-reduce:transition-none"
                    onChange={({ value }) => {
                      password.set(value);
                      if (error()) error.set(null);
                    }}
                    onSubmit={({ value }) => void submit(value)}
                  />
                </View>
                <Button
                  variant="ghost"
                  size="iconSm"
                  accessibilityLabel={reveal() ? "Hide password" : "Show password"}
                  disabled={busy()}
                  class="shrink-0 motion-reduce:transition-none"
                  onPress={() => reveal.update((v) => !v)}
                >
                  <Icon
                    name={reveal() ? "eye-off" : "eye"}
                    size={15}
                    color="foreground"
                  />
                </Button>
              </View>
              <If when={error()}>
                <Text
                  class="text-xs text-destructive"
                  accessibilityLiveRegion="polite"
                >
                  {error()}
                </Text>
              </If>
            </View>

            <Button
              testID="auth-unlock"
              variant="default"
              label={submitting() ? "Unlocking…" : "Unlock"}
              disabled={busy()}
              class="w-full transition-colors duration-120 motion-reduce:transition-none active:bg-primary/80"
              onPress={() => void submit(password())}
            />
          </View>

          <If when={!IS_WEB}>
            <View class="w-full px-5">
              <ServerAddressForm disabled={submitting()} testID="auth-server-url" />
            </View>
          </If>
        </View>
      </View>
      <ToastRegion />
    </View>
  );
}
