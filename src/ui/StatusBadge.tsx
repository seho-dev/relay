import { Text, View } from "nsh";
import { Icon, type IconColorToken, type IconName } from "./Icon";

export type StatusKind =
  | "ready"
  | "running"
  | "stopped"
  | "failed"
  | "waiting_approval"
  | "completed"
  | "filtered"
  | "skipped"
  | "not_run"
  | "unknown"
  | "archived"
  | "starting"
  | "healthy"
  | "degraded"
  | "pending_removal"
  | "restart_required"
  | "syncing"
  | "status_unavailable"
  | "pending";

interface StatusMeta {
  label: string;
  icon: IconName;
  containerClass: string;
  textClass: string;
  iconColor: IconColorToken;
}

const STATUS_META: Record<StatusKind, StatusMeta> = {
  ready: {
    label: "Ready",
    icon: "check-circle",
    containerClass: "bg-success-muted border-success/30",
    textClass: "text-success",
    iconColor: "success",
  },
  healthy: {
    label: "Healthy",
    icon: "check-circle",
    containerClass: "bg-success-muted border-success/30",
    textClass: "text-success",
    iconColor: "success",
  },
  completed: {
    label: "Completed",
    icon: "check-circle",
    containerClass: "bg-success-muted border-success/30",
    textClass: "text-success",
    iconColor: "success",
  },
  running: {
    label: "Running",
    icon: "play-circle",
    containerClass: "bg-info-muted border-info/30",
    textClass: "text-info",
    iconColor: "info",
  },
  starting: {
    label: "Starting",
    icon: "clock",
    containerClass: "bg-info-muted border-info/30",
    textClass: "text-info",
    iconColor: "info",
  },
  waiting_approval: {
    label: "Needs approval",
    icon: "pause-circle",
    containerClass: "bg-warning-muted border-warning/30",
    textClass: "text-warning",
    iconColor: "warning",
  },
  degraded: {
    label: "Degraded",
    icon: "alert-triangle",
    containerClass: "bg-warning-muted border-warning/30",
    textClass: "text-warning",
    iconColor: "warning",
  },
  restart_required: {
    label: "Restart required",
    icon: "refresh",
    containerClass: "bg-warning-muted border-warning/30",
    textClass: "text-warning",
    iconColor: "warning",
  },
  failed: {
    label: "Failed",
    icon: "x-circle",
    containerClass: "bg-destructive-muted border-destructive/30",
    textClass: "text-destructive",
    iconColor: "destructive",
  },
  pending_removal: {
    label: "Pending removal",
    icon: "trash",
    containerClass: "bg-destructive-muted border-destructive/30",
    textClass: "text-destructive",
    iconColor: "destructive",
  },
  unknown: {
    label: "Unknown",
    icon: "help-circle",
    containerClass: "bg-warning-muted border-warning/30",
    textClass: "text-warning",
    iconColor: "warning",
  },
  syncing: {
    label: "Syncing",
    icon: "refresh",
    containerClass: "bg-muted border-border",
    textClass: "text-foreground",
    iconColor: "muted-foreground",
  },
  status_unavailable: {
    label: "Status unavailable",
    icon: "help-circle",
    containerClass: "bg-muted border-border",
    textClass: "text-foreground",
    iconColor: "muted-foreground",
  },
  stopped: {
    label: "Stopped",
    icon: "clock",
    containerClass: "bg-muted border-border",
    textClass: "text-muted-foreground",
    iconColor: "muted-foreground",
  },
  skipped: {
    label: "Skipped",
    icon: "skip-forward",
    containerClass: "bg-muted border-border",
    textClass: "text-muted-foreground",
    iconColor: "muted-foreground",
  },
  filtered: {
    label: "Filtered",
    icon: "skip-forward",
    containerClass: "bg-muted border-border",
    textClass: "text-muted-foreground",
    iconColor: "muted-foreground",
  },
  not_run: {
    label: "Not run",
    icon: "skip-forward",
    containerClass: "bg-muted border-border",
    textClass: "text-muted-foreground",
    iconColor: "muted-foreground",
  },
  archived: {
    label: "Archived",
    icon: "archive",
    containerClass: "bg-muted border-border",
    textClass: "text-muted-foreground",
    iconColor: "muted-foreground",
  },
  pending: {
    label: "Pending",
    icon: "clock",
    containerClass: "bg-muted border-border",
    textClass: "text-muted-foreground",
    iconColor: "muted-foreground",
  },
};

export function StatusBadge(props: {
  status: StatusKind;
  label?: string;
  compact?: boolean;
}) {
  const meta = () => STATUS_META[props.status];
  const displayLabel = () => props.label ?? meta().label;
  return (
    <View
      class={`flex-row items-center gap-1 rounded-full border self-start ${props.compact ? "px-1.5 py-0.5" : "px-2 py-0.5"} ${meta().containerClass}`}
    >
      <Icon name={meta().icon} size={11} color={meta().iconColor} />
      <Text class={`text-xs font-medium ${meta().textClass}`}>
        {displayLabel()}
      </Text>
    </View>
  );
}
