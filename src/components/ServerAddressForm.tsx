import { cleanup, signal, Text, View, type ViewRef } from "nsh";
import { DEFAULT_SERVER_URL, IS_WEB } from "../api/http";
import { serverUrl, updateServerUrl } from "../store/connection";
import { pushToast } from "../store/toasts";
import {
  animateNextLayout,
  Button,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Icon,
  Input,
  MOTION,
} from "../ui";

const changing = signal(false);
export const changingServer = () => changing();

function AddressFields(props: { disabled?: boolean; focusOnMount?: boolean; testID?: string }) {
  const draft = signal<string | null>(null);
  const error = signal<string | null>(null);
  const value = () => draft() ?? serverUrl();
  const busy = () => changingServer() || props.disabled;
  let input: ViewRef | undefined;
  let disposed = false;
  let needsFocus = props.focusOnMount;
  cleanup(() => { disposed = true; });

  const connect = async (url: string) => {
    if (IS_WEB || busy()) return;
    changing.set(true);
    error.set(null);
    const request = updateServerUrl(url);
    const target = serverUrl();
    try {
      await request;
      if (!disposed) draft.set(null);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      if (serverUrl() !== target) return;
      // Checking a new server can replace the page before the request finishes.
      if (disposed) pushToast("error", "Could not connect to server", message);
      else {
        error.set(message);
        input?.focus();
      }
    } finally {
      changing.set(false);
    }
  };

  return (
    <View class="gap-2 w-full">
      <Text class="text-xs font-medium text-foreground">Relay daemon URL</Text>
      <Input
        ref={(node) => { input = node; }}
        testID={props.testID ?? "server-url"}
        type="url"
        value={value()}
        placeholder={DEFAULT_SERVER_URL}
        accessibilityLabel="Relay daemon URL"
        invalid={Boolean(error())}
        readonly={busy()}
        class="font-mono motion-reduce:transition-none"
        onLayout={() => {
          if (!needsFocus || !input) return;
          needsFocus = false;
          input.focus();
        }}
        onChange={({ value }) => {
          draft.set(value);
          error.set(null);
        }}
        onSubmit={({ value }) => void connect(value)}
      />
      <If when={error()}>
        <Text class="text-xs text-destructive" accessibilityLiveRegion="polite">
          {error()}
        </Text>
      </If>
      <View class="flex-row flex-wrap gap-2">
        <Button
          testID="connect-server"
          variant="outline"
          size="sm"
          label={changingServer() ? "Connecting…" : "Connect to server"}
          disabled={busy()}
          class="motion-reduce:transition-none"
          onPress={() => void connect(value())}
        />
        <Button
          variant="ghost"
          size="sm"
          label="Reset default"
          disabled={busy()}
          class="motion-reduce:transition-none"
          onPress={() => void connect(DEFAULT_SERVER_URL)}
        />
      </View>
    </View>
  );
}

export function ServerAddressForm(props: {
  disabled?: boolean;
  disclose?: boolean;
  centerTrigger?: boolean;
  testID?: string;
}) {
  if (IS_WEB) return null;
  if (!props.disclose) return <AddressFields {...props} />;

  const expanded = signal(false);
  let trigger: ViewRef | undefined;
  return (
    <Collapsible
      class="w-full max-w-sm gap-2"
      open={expanded()}
      disabled={changingServer() || props.disabled}
      onOpenChange={({ open }) => {
        animateNextLayout(MOTION.fast);
        expanded.set(open);
        if (!open) trigger?.focus();
      }}
    >
      <CollapsibleTrigger
        ref={trigger}
        testID="change-server"
        label="Change server"
        variant="outline"
        size="sm"
        class={`dark:text-foreground dark:hover:text-accent-foreground motion-reduce:transition-none ${props.centerTrigger ? "self-center" : "self-start"}`}
      >
        <Icon name={expanded() ? "chevron-up" : "chevron-down"} size={12} color="muted-foreground" />
      </CollapsibleTrigger>
      <CollapsibleContent>
        <AddressFields disabled={props.disabled} focusOnMount />
      </CollapsibleContent>
    </Collapsible>
  );
}
