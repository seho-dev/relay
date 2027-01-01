export type PluginStatus = "ready" | "stopped" | "failed";
export type InstanceStatus = "running" | "stopped" | "failed";
export type ListenerHealth = "starting" | "healthy" | "degraded" | "failed";
export type RunStatus =
  | "running"
  | "waiting_approval"
  | "completed"
  | "filtered"
  | "failed"
  | "unknown"
  | "archived";
export type StepStatus =
  | "running"
  | "completed"
  | "skipped"
  | "failed"
  | "unknown";
export type QuickActionStatus = "running" | "completed" | "failed" | "unknown";
export type ExecutionMode = "auto" | "manual";
export type WhenFalse = "skip" | "stop";
export type EventKind =
  | "state"
  | "log"
  | "plugin"
  | "instance"
  | "listener_health"
  | "resync";

export interface TriggerDef {
  id: string;
  name: string;
  outputSchema?: OutputSchema | null;
}

export interface ActionDef {
  id: string;
  name: string;
  schema: JsonSchema;
  outputSchema?: OutputSchema | null;
}

export interface OutputSchema {
  type?: string;
  title?: string;
  description?: string;
  properties?: Record<string, OutputSchema>;
  items?: OutputSchema;
}

export interface QuickActionDef {
  id: string;
  name: string;
  schema: JsonSchema;
  requires: string[];
}

export interface PluginManifest {
  id: string;
  protocolVersion: number;
  hostVersion: string;
  type: "ai" | null;
  name: string;
  configSchema: JsonSchema;
  triggers: TriggerDef[];
  actions: ActionDef[];
  quickActions: QuickActionDef[];
}

export interface SelectOption {
  label: string;
  value: unknown;
}

export interface ContextArtifact {
  kind: string;
  data: unknown;
}

export interface ExecuteOutput {
  output: unknown;
  artifacts: ContextArtifact[];
}

export interface PluginState {
  pluginId: string;
  status: PluginStatus;
  lastError: string | null;
}

export interface PluginInstallation {
  pluginId: string;
  pendingRemoval: boolean;
  restartRequired: boolean;
}

export interface InstanceState {
  instanceId: string;
  status: InstanceStatus;
  lastError: string | null;
  listenerHealth?: ListenerHealth | null;
}

export interface Instance {
  id: string;
  pluginId: string;
  name: string;
  config: Record<string, unknown>;
  enabled: boolean;
  timeoutSeconds?: number | null;
}

export interface Trigger {
  instanceId: string;
  triggerId: string;
}

export interface Step {
  id: string;
  instanceId: string;
  actionId: string;
  params: Record<string, unknown>;
  executionMode: ExecutionMode;
  when?: string | null;
  whenFalse?: WhenFalse;
}

export interface Workflow {
  id: string;
  name: string;
  enabled: boolean;
  trigger?: Trigger | null;
  steps: Step[];
}

export interface StepResult {
  executionId?: string | null;
  id: string;
  status: StepStatus;
  error?: string | null;
  resolvedConfig: unknown;
  output: unknown;
}

export interface QuickActionRecord {
  executionId: string;
  status: QuickActionStatus;
  instanceId: string;
  actionId: string;
  params: unknown;
  result?: ExecuteOutput | null;
  error?: string | null;
}

export interface Run {
  id: string;
  workflow: Workflow;
  trigger: unknown;
  status: RunStatus;
  cursor: number;
  approveAll: boolean;
  resolvedConfig?: unknown | null;
  steps: StepResult[];
  artifacts: ContextArtifact[];
  logs: string[];
  quickActions: QuickActionRecord[];
  error?: string | null;
  createdAt: number;
}

export interface RelayEvent {
  runId?: string;
  pluginId?: string;
  instanceId?: string;
  kind: EventKind;
  data: unknown;
}

export type JsonSchemaWidget = "text" | "secret" | "select";

export interface JsonSchemaNotRule {
  required?: string[];
  anyOf?: JsonSchemaNotRule[];
}

export interface JsonSchemaBranch {
  properties?: Record<string, { const?: unknown }>;
  required?: string[];
  not?: JsonSchemaNotRule;
}

export interface JsonSchemaProperty {
  type?: string;
  title?: string;
  description?: string;
  default?: unknown;
  enum?: unknown[];
  const?: unknown;
  minLength?: number;
  maxLength?: number;
  minimum?: number;
  maximum?: number;
  pattern?: string;
  format?: string;
  properties?: Record<string, JsonSchemaProperty>;
  required?: string[];
  additionalProperties?: boolean;
  "x-widget"?: JsonSchemaWidget;
  "x-options-source"?: string;
  "x-depends-on"?: string[];
}

export interface JsonSchema {
  type?: string;
  title?: string;
  description?: string;
  properties?: Record<string, JsonSchemaProperty>;
  required?: string[];
  additionalProperties?: boolean;
  oneOf?: JsonSchemaBranch[];
}

export type WsStatus = "connecting" | "connected" | "disconnected";
export type ConnectionStatus = "connecting" | "connected" | "error";
export type AppearanceMode = "system" | "light" | "dark";
export type PageId =
  | "dashboard"
  | "workflows"
  | "runs"
  | "instances"
  | "plugins"
  | "settings";

export interface AuthStatus {
  authRequired: boolean;
  authenticated: boolean;
}

export interface AuthSession extends AuthStatus {
  token: string | null;
  expiresAt: number | null;
}

export interface DaemonSettings {
  proxy: {
    url: string | null;
    plugins: Record<string, boolean>;
    urlManagedByEnv: boolean;
  };
  network: {
    allowLan: boolean;
    port: number;
    effectiveListen: string;
    managedByEnv: boolean;
    requiresAuth: boolean;
  };
  auth: {
    hasPassword: boolean;
    authRequired: boolean;
    managedByEnv: boolean;
  };
  web: {
    enabled: boolean;
    effectiveEnabled: boolean;
    dirReady: boolean;
    managedByEnv: boolean;
  };
}

export interface DaemonSettingsPatch {
  proxy?: {
    url?: string | null;
    plugins?: Record<string, boolean>;
  };
  network?: {
    allowLan?: boolean;
    port?: number;
  };
  auth?: {
    password?: string | null;
  };
  web?: {
    enabled?: boolean;
  };
}
