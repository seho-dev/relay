import { batch, cleanup, effect, signal, Text, View } from "nsh";
import type { Workflow } from "../api/types";
import { startWorkflowRun } from "../api/workflows";
import { navigateTo } from "../store/app";
import { captureSession } from "../store/connection";
import { upsertRun } from "../store/runs";
import { pushToast } from "../store/toasts";
import {
  Alert,
  AlertDescription,
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Textarea,
} from "../ui";

export function RunWorkflowDialog(props: {
  open: boolean;
  workflow: Workflow | null;
  onOpenChange: (open: boolean) => void;
}) {
  const payloadText = signal("{}");
  const error = signal<string | null>(null);
  const submitting = signal(false);
  let disposed = false;
  let dialogVersion = 0;
  cleanup(() => { disposed = true; });

  effect(() => {
    dialogVersion += 1;
    if (props.open) {
      payloadText.set("{}");
      error.set(null);
      submitting.set(false);
    }
  });

  const submit = async () => {
    const wf = props.workflow;
    if (!wf || submitting()) return;
    let parsed: unknown;
    try {
      parsed = JSON.parse(payloadText().trim() || "{}");
    } catch {
      error.set("Enter valid JSON for the trigger payload.");
      return;
    }
    const { base, isCurrent: isCurrentSession } = captureSession();
    const version = dialogVersion;
    const isCurrent = () =>
      !disposed && version === dialogVersion && props.open &&
      props.workflow?.id === wf.id && isCurrentSession();
    submitting.set(true);
    error.set(null);
    try {
      const run = await startWorkflowRun(base, wf.id, parsed);
      if (!isCurrentSession()) return;
      batch(() => {
        upsertRun(run);
        if (isCurrent()) {
          props.onOpenChange(false);
          navigateTo("runs", { runId: run.id });
        }
      });
      pushToast("success", "Run started", run.workflow.name);
    } catch (err) {
      if (isCurrent()) error.set(err instanceof Error ? err.message : String(err));
    } finally {
      if (!disposed && version === dialogVersion) submitting.set(false);
    }
  };

  return (
    <Dialog
      open={props.open}
      onOpenChange={({ open }) => props.onOpenChange(open)}
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle
            text={
              props.workflow
                ? `Run “${props.workflow.name}”`
                : "Run workflow"
            }
          />
          <DialogDescription text="Provide the JSON trigger payload passed to workflow templates as trigger.*" />
        </DialogHeader>
        <View class="gap-3 py-2">
          <View class="gap-1.5">
            <Text class="text-xs font-medium text-foreground">
              Trigger payload (JSON)
            </Text>
            <Textarea
              value={payloadText()}
              placeholder="{}"
              invalid={Boolean(error())}
              accessibilityLabel="Trigger payload"
              class="font-mono min-h-28"
              onChange={({ value }) => payloadText.set(value)}
            />
          </View>
          <If when={error()}>
            <Alert variant="destructive" icon="circle-alert">
              <AlertDescription description={error()} />
            </Alert>
          </If>
        </View>
        <DialogFooter>
          <Button
            variant="outline"
            label="Cancel"
            onPress={() => props.onOpenChange(false)}
          />
          <Button
            variant="default"
            icon="sparkles"
            label={submitting() ? "Starting..." : "Start run"}
            disabled={submitting() || !props.workflow}
            onPress={submit}
          />
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
