import { expect, test } from "nsh/test";
import {
  buildSubmissionPayload,
  extractDependsOnState,
  initFormValues,
  resolveConditionalBranch,
  validateFormValues,
} from "../schema";
import type { JsonSchema } from "../types";

const mattermostConfigSchema: JsonSchema = {
  type: "object",
  additionalProperties: false,
  properties: {
    baseUrl: {
      type: "string",
      title: "Mattermost base URL",
      format: "uri",
    },
    authMode: {
      type: "string",
      enum: ["pat", "password"],
      title: "Authentication mode",
    },
    token: {
      type: "string",
      minLength: 1,
      title: "Personal access token",
      "x-widget": "secret",
    },
    loginId: { type: "string", minLength: 1, title: "Login ID" },
    password: {
      type: "string",
      minLength: 1,
      title: "Password",
      "x-widget": "secret",
    },
  },
  required: ["baseUrl", "authMode"],
  oneOf: [
    {
      properties: { authMode: { const: "pat" } },
      required: ["token"],
      not: {
        anyOf: [{ required: ["loginId"] }, { required: ["password"] }],
      },
    },
    {
      properties: { authMode: { const: "password" } },
      required: ["loginId", "password"],
      not: { required: ["token"] },
    },
  ],
};

const gitlabConfigSchema: JsonSchema = {
  type: "object",
  additionalProperties: false,
  properties: {
    baseUrl: {
      type: "string",
      title: "GitLab origin",
      default: "https://gitlab.com",
    },
    token: {
      type: "string",
      title: "Personal access token",
      minLength: 1,
      "x-widget": "secret",
    },
    pollIntervalSeconds: {
      type: "integer",
      minimum: 10,
      maximum: 3600,
      default: 60,
    },
  },
  required: ["baseUrl", "token"],
};

const demoConfigSchema: JsonSchema = {
  type: "object",
  properties: {
    name: { type: "string", title: "Name", "x-widget": "text" },
    token: { type: "string", title: "Token", "x-widget": "secret" },
    prefix: { type: "string", title: "Option prefix", "x-widget": "text" },
    choice: {
      type: "string",
      title: "Choice",
      "x-widget": "select",
      "x-options-source": "choices",
      "x-depends-on": ["prefix", "token"],
    },
    autoPing: { type: "boolean", title: "Emit one ping" },
    pingDelayMs: { type: "integer", minimum: 0 },
  },
  required: ["name", "token"],
};

const acpConfigSchema: JsonSchema = {
  type: "object",
  additionalProperties: false,
  properties: {
    tool: {
      type: "string",
      title: "Tool",
      enum: ["claude-code", "codex", "opencode"],
    },
    path: { type: "string", title: "Executable path", minLength: 1 },
  },
  required: ["tool", "path"],
};

const acpPromptActionSchema: JsonSchema = {
  type: "object",
  additionalProperties: false,
  properties: {
    prompt: { type: "string", title: "Prompt", minLength: 1 },
    workspaceDir: {
      type: "string",
      title: "Workspace directory",
      minLength: 1,
    },
    model: {
      type: "string",
      title: "Model",
      "x-widget": "select",
      "x-options-source": "models",
      "x-depends-on": ["workspaceDir"],
    },
  },
  required: ["prompt"],
};

const demoConsumeSchema: JsonSchema = {
  type: "object",
  properties: {
    message: { type: "string" },
    count: { type: "integer", minimum: 1 },
    item: { type: "object" },
  },
  required: ["item"],
};

const mattermostActionSchema: JsonSchema = {
  type: "object",
  additionalProperties: false,
  properties: {
    channelId: { type: "string", pattern: "^[a-z0-9]{26}$" },
  },
  required: ["channelId"],
};

test("prefills defaults on create and preserves redacted secrets on edit", () => {
  const created = initFormValues(gitlabConfigSchema, null, false);
  expect(created.values.baseUrl).toBe("https://gitlab.com");
  expect(created.values.pollIntervalSeconds).toBe("60");
  expect(created.values.token).toBe("");
  expect(created.redactedSecrets.size).toBe(0);

  const edited = initFormValues(
    gitlabConfigSchema,
    { baseUrl: "https://git.corp", token: null, pollIntervalSeconds: 120 },
    true,
  );
  expect(edited.values.baseUrl).toBe("https://git.corp");
  expect(edited.values.pollIntervalSeconds).toBe("120");
  expect(edited.values.token).toBe("");
  expect(edited.redactedSecrets.has("token")).toBe(true);

  const errors = validateFormValues(gitlabConfigSchema, edited.values, {
    isEdit: true,
    redactedSecrets: edited.redactedSecrets,
  });
  expect(errors).toEqual({});

  const payload = buildSubmissionPayload(gitlabConfigSchema, edited.values, {
    isEdit: true,
    redactedSecrets: edited.redactedSecrets,
  });
  expect(payload).toEqual({
    baseUrl: "https://git.corp",
    token: null,
    pollIntervalSeconds: 120,
  });

  const replaced = buildSubmissionPayload(
    gitlabConfigSchema,
    { ...edited.values, token: "glpat-new" },
    { isEdit: true, redactedSecrets: edited.redactedSecrets },
  );
  expect(replaced.token).toBe("glpat-new");
});

test("handles Mattermost oneOf conditionals and strips forbidden keys", () => {
  const patValues = {
    baseUrl: "https://chat.example.com",
    authMode: "pat",
    token: "secret-pat",
    loginId: "alice",
    password: "ignored-password",
  };
  const patCond = resolveConditionalBranch(mattermostConfigSchema, patValues);
  expect(patCond.requiredKeys.has("token")).toBe(true);
  expect(patCond.forbiddenKeys.has("loginId")).toBe(true);
  expect(patCond.forbiddenKeys.has("password")).toBe(true);
  expect(validateFormValues(mattermostConfigSchema, patValues)).toEqual({});
  expect(buildSubmissionPayload(mattermostConfigSchema, patValues)).toEqual({
    baseUrl: "https://chat.example.com",
    authMode: "pat",
    token: "secret-pat",
  });

  const pwValues = {
    baseUrl: "https://chat.example.com",
    authMode: "password",
    token: "leftover-pat",
    loginId: "",
    password: "",
  };
  const pwErrors = validateFormValues(mattermostConfigSchema, pwValues);
  expect(pwErrors.loginId).toBeDefined();
  expect(pwErrors.password).toBeDefined();
  expect(pwErrors.token).toBeUndefined();

  const pwPayload = buildSubmissionPayload(mattermostConfigSchema, {
    ...pwValues,
    loginId: "alice",
    password: "pw",
  });
  expect(pwPayload).toEqual({
    baseUrl: "https://chat.example.com",
    authMode: "password",
    loginId: "alice",
    password: "pw",
  });
});

test("requires executable path in ACP instance config and preserves its value", () => {
  const config = { tool: "opencode", path: "/opt/tool bin/opencode" };
  expect(
    validateFormValues(acpConfigSchema, { tool: config.tool }).path,
  ).toBeDefined();
  expect(validateFormValues(acpConfigSchema, config)).toEqual({});
  expect(buildSubmissionPayload(acpConfigSchema, config)).toEqual(config);
});

test("omits empty optional fields and excludes secrets from x-depends-on", () => {
  const acpValues = { prompt: "hello", workspaceDir: "" };
  expect(validateFormValues(acpPromptActionSchema, acpValues)).toEqual({});
  expect(buildSubmissionPayload(acpPromptActionSchema, acpValues)).toEqual({
    prompt: "hello",
  });
  expect(
    extractDependsOnState(acpPromptActionSchema, "model", {
      prompt: "hello",
      workspaceDir: "/tmp/project",
    }),
  ).toEqual({ workspaceDir: "/tmp/project" });

  const formState = extractDependsOnState(demoConfigSchema, "choice", {
    name: "alpha",
    prefix: "X-",
    token: "do-not-send",
  });
  expect(formState).toEqual({ prefix: "X-" });
});

test("allows templates on typed action parameters and validates literals", () => {
  const templated = {
    message: "Hello {{ trigger.name }}",
    count: "{{ trigger.count }}",
    item: "{{ steps.s1.output }}",
  };
  expect(
    validateFormValues(demoConsumeSchema, templated, { allowTemplates: true }),
  ).toEqual({});
  expect(
    buildSubmissionPayload(demoConsumeSchema, templated, {
      allowTemplates: true,
    }),
  ).toEqual(templated);

  const literalErrors = validateFormValues(
    demoConsumeSchema,
    { count: "0", item: "not json" },
    { allowTemplates: true },
  );
  expect(literalErrors.count).toBeDefined();
  expect(literalErrors.item).toBeDefined();

  const patternErrors = validateFormValues(
    mattermostActionSchema,
    { channelId: "bad" },
    { allowTemplates: true },
  );
  expect(patternErrors.channelId).toBeDefined();
  expect(
    validateFormValues(
      mattermostActionSchema,
      { channelId: "{{ trigger.channelId }}" },
      { allowTemplates: true },
    ),
  ).toEqual({});
});
