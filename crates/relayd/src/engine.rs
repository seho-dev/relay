use super::{
    model::{
        Event, EventKind, ExecutionMode, QuickActionRecord, QuickActionStatus, Run, RunStatus,
        StepResult, StepStatus, WhenFalse,
    },
    template, Kernel,
};
use anyhow::{anyhow, ensure, Context, Result};
use relay_sdk::{ExecuteContext, ExecuteOutput, TriggerEvent};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use uuid::Uuid;

const MAX_RUN_LOGS: usize = 1024;
const MAX_RUN_LOG_BYTES: usize = 256 * 1024;

fn log_fits(logs: &[String], log: &str) -> bool {
    logs.len() < MAX_RUN_LOGS
        && logs.iter().map(String::len).sum::<usize>() + log.len() <= MAX_RUN_LOG_BYTES
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

impl Kernel {
    pub fn runs(&self) -> Result<Vec<Run>> {
        self.store.list_desc("runs")
    }
    pub fn run(&self, id: &str) -> Result<Run> {
        self.store.get("runs", id)
    }
    async fn run_lock(&self, id: &str) -> Arc<Mutex<()>> {
        self.runs.lock().await.entry(id.into()).or_default().clone()
    }
    fn persist(&self, run: &Run) -> Result<()> {
        self.store.put("runs", &run.id, run)?;
        let _ = self.events.send(Event {
            run_id: Some(run.id.clone()),
            plugin_id: None,
            instance_id: None,
            kind: EventKind::State,
            data: json!({"status":run.status,"cursor":run.cursor}),
        });
        Ok(())
    }
    pub async fn start_run(self: &Arc<Self>, workflow_id: &str, trigger: Value) -> Result<Run> {
        let kernel = self.clone();
        let workflow_id = workflow_id.to_owned();
        self.operations
            .run(async move { kernel.start_run_inner(&workflow_id, trigger).await })
            .await
    }
    async fn start_run_inner(&self, workflow_id: &str, trigger: Value) -> Result<Run> {
        let workflow = self.store.get("workflows", workflow_id)?;
        let mut run = Run {
            id: Uuid::new_v4().to_string(),
            workflow,
            trigger,
            status: RunStatus::Running,
            cursor: 0,
            approve_all: false,
            resolved_config: None,
            steps: vec![],
            artifacts: vec![],
            logs: vec![],
            quick_actions: vec![],
            error: None,
            created_at: now_millis(),
        };
        let lock = self.run_lock(&run.id).await;
        let _guard = lock.lock().await;
        self.persist(&run)?;
        self.advance(&mut run, false).await?;
        Ok(run)
    }
    pub(super) async fn dispatch(self: &Arc<Self>, event: TriggerEvent) -> Result<()> {
        {
            let _guard = self.instances_lock.read().await;
            if !self.instance_plain(&event.instance_id)?.enabled {
                return Ok(());
            }
        }
        for workflow in self.workflows()? {
            if workflow.enabled
                && workflow.trigger.as_ref().is_some_and(|t| {
                    t.instance_id == event.instance_id && t.trigger_id == event.trigger_id
                })
            {
                if let Err(error) = self.start_run(&workflow.id, event.payload.clone()).await {
                    eprintln!("workflow {}: {error:#}", workflow.id);
                }
            }
        }
        Ok(())
    }
    fn context(run: &Run) -> Value {
        let steps: serde_json::Map<String, Value> = run
            .steps
            .iter()
            .map(|s| {
                (
                    s.id.clone(),
                    json!({"output":s.output,"resolvedConfig":s.resolved_config,"status":s.status}),
                )
            })
            .collect();
        json!({"trigger":run.trigger,"steps":steps,"artifacts":run.artifacts})
    }
    async fn execute(
        &self,
        run: &mut Run,
        instance_id: &str,
        action_id: &str,
        params: Value,
        quick: bool,
    ) -> Result<ExecuteOutput> {
        let _guard = self.instances_lock.read().await;
        let instance = self.instance_plain(instance_id)?;
        ensure!(instance.enabled, "instance disabled");
        let plugin = self.plugin(&instance.plugin_id)?;
        let manifest = plugin.describe();
        let schema = if quick {
            let action = manifest
                .quick_actions
                .iter()
                .find(|a| a.id == action_id)
                .context("unknown quick action")?;
            ensure!(
                action
                    .requires
                    .iter()
                    .all(|kind| run.artifacts.iter().any(|a| &a.kind == kind)),
                "required artifact missing"
            );
            &action.schema
        } else {
            &manifest
                .actions
                .iter()
                .find(|a| a.id == action_id)
                .context("unknown action")?
                .schema
        };
        jsonschema::validate(schema, &params).map_err(|_| anyhow!("invalid action parameters"))?;
        let (log_tx, mut log_rx) = mpsc::channel(64);
        let execution_id = if quick {
            run.quick_actions
                .last()
                .context("missing quick execution")?
                .execution_id
                .clone()
        } else {
            run.steps
                .get(run.cursor)
                .and_then(|s| s.execution_id.clone())
                .context("missing step execution")?
        };
        let future = plugin.execute(
            ExecuteContext {
                execution_id,
                instance_id: instance_id.into(),
                instance_config: instance.config,
                action_id: action_id.into(),
                params,
                artifacts: run.artifacts.clone(),
                log_tx,
            },
            instance.timeout_seconds,
        );
        tokio::pin!(future);
        let result;
        loop {
            tokio::select! {
                output = &mut future => { result = output; break; }
                Some(log) = log_rx.recv() => { if let Err(error)=self.log(run, log) {eprintln!("run {} log persistence: {error:#}",run.id);} }
            }
        }
        while let Ok(log) = log_rx.try_recv() {
            if let Err(error) = self.log(run, log) {
                eprintln!("run {} log persistence: {error:#}", run.id);
            }
        }
        result
    }
    fn log(&self, run: &mut Run, log: String) -> Result<()> {
        if !log_fits(&run.logs, &log) {
            return Ok(());
        }
        let index = run.logs.len();
        run.logs.push(log.clone());
        self.store.put("runs", &run.id, run)?;
        let _ = self.events.send(Event {
            run_id: Some(run.id.clone()),
            plugin_id: None,
            instance_id: None,
            kind: EventKind::Log,
            data: json!({ "index": index, "line": log }),
        });
        Ok(())
    }
    async fn advance(&self, run: &mut Run, approve_current: bool) -> Result<()> {
        if let Err(error) = self.advance_steps(run, approve_current).await {
            run.status = if error.is::<crate::process::UnknownExecution>() {
                RunStatus::Unknown
            } else {
                RunStatus::Failed
            };
            if run.steps.len() > run.cursor {
                run.steps[run.cursor].status = if run.status == RunStatus::Unknown {
                    StepStatus::Unknown
                } else {
                    StepStatus::Failed
                };
                run.steps[run.cursor].error = Some(error.to_string());
            } else {
                if let Some(step) = run.workflow.steps.get(run.cursor) {
                    run.steps.push(StepResult {
                        execution_id: None,
                        id: step.id.clone(),
                        status: if run.status == RunStatus::Unknown {
                            StepStatus::Unknown
                        } else {
                            StepStatus::Failed
                        },
                        error: Some(error.to_string()),
                        resolved_config: run.resolved_config.clone().unwrap_or(Value::Null),
                        output: Value::Null,
                    });
                }
            }
            run.error = Some(error.to_string());
        }
        self.persist(run)
    }
    async fn advance_steps(&self, run: &mut Run, mut approve_current: bool) -> Result<()> {
        while run.cursor < run.workflow.steps.len() {
            let step = run.workflow.steps[run.cursor].clone();
            let context = Self::context(run);
            if run.resolved_config.is_none() {
                if let Some(when) = &step.when {
                    if !template::condition(when, &context)? {
                        run.steps.push(StepResult {
                            id: step.id,
                            execution_id: None,
                            status: StepStatus::Skipped,
                            error: None,
                            resolved_config: Value::Null,
                            output: Value::Null,
                        });
                        run.cursor += 1;
                        if step.when_false == WhenFalse::Stop {
                            run.status = RunStatus::Filtered;
                            return Ok(());
                        }
                        self.persist(run)?;
                        continue;
                    }
                }
                run.resolved_config = Some(template::resolve(&step.params, &context)?);
            }
            if step.execution_mode == ExecutionMode::Manual && !run.approve_all && !approve_current
            {
                run.status = RunStatus::WaitingApproval;
                return Ok(());
            }
            approve_current = false;
            run.status = RunStatus::Running;
            self.persist(run)?;
            let params = run
                .resolved_config
                .clone()
                .expect("step config should be resolved before execution");
            run.steps.push(StepResult {
                execution_id: Some(Uuid::new_v4().to_string()),
                id: step.id.clone(),
                status: StepStatus::Running,
                error: None,
                resolved_config: params.clone(),
                output: Value::Null,
            });
            self.persist(run)?;
            let output = self
                .execute(
                    run,
                    &step.instance_id,
                    &step.action_id,
                    params.clone(),
                    false,
                )
                .await?;
            run.artifacts.extend(output.artifacts);
            run.steps[run.cursor] = StepResult {
                id: step.id,
                execution_id: run.steps[run.cursor].execution_id.clone(),
                status: StepStatus::Completed,
                error: None,
                resolved_config: params,
                output: output.output,
            };
            run.resolved_config = None;
            run.cursor += 1;
            self.persist(run)?;
        }
        run.status = RunStatus::Completed;
        Ok(())
    }
    fn ensure_manual_step(run: &Run, step_id: &str) -> Result<()> {
        ensure!(
            run.status == RunStatus::WaitingApproval,
            "run is not awaiting approval"
        );
        ensure!(
            run.workflow.steps.get(run.cursor).is_some_and(|step| {
                step.id == step_id && step.execution_mode == ExecutionMode::Manual
            }),
            "stepId does not match current manual step"
        );
        Ok(())
    }
    pub async fn draft(&self, id: &str, step_id: &str, config: Value) -> Result<Run> {
        let lock = self.run_lock(id).await;
        let _guard = lock.lock().await;
        let mut run = self.run(id)?;
        Self::ensure_manual_step(&run, step_id)?;
        run.resolved_config = Some(config);
        self.persist(&run)?;
        Ok(run)
    }
    pub async fn resume(self: &Arc<Self>, id: &str, step_id: &str, mode: &str) -> Result<Run> {
        ensure!(mode == "step" || mode == "all", "mode must be step or all");
        let kernel = self.clone();
        let (id, step_id, mode) = (id.to_owned(), step_id.to_owned(), mode.to_owned());
        self.operations
            .run(async move { kernel.resume_inner(&id, &step_id, &mode).await })
            .await
    }
    async fn resume_inner(&self, id: &str, step_id: &str, mode: &str) -> Result<Run> {
        let lock = self.run_lock(id).await;
        let _guard = lock.lock().await;
        let mut run = self.run(id)?;
        Self::ensure_manual_step(&run, step_id)?;
        run.approve_all = mode == "all";
        self.advance(&mut run, true).await?;
        Ok(run)
    }
    pub async fn rerun(
        self: &Arc<Self>,
        id: &str,
        step_id: &str,
        acknowledge_unknown: bool,
        expected_execution_id: Option<String>,
    ) -> Result<Run> {
        let guard = self
            .run_lock(id)
            .await
            .try_lock_owned()
            .context("run is busy")?;
        let kernel = self.clone();
        let (id, step_id) = (id.to_owned(), step_id.to_owned());
        self.operations
            .run(async move {
                let _guard = guard;
                let mut run = kernel.run(&id)?;
                let expected_status = match run.status {
                    RunStatus::Failed => StepStatus::Failed,
                    RunStatus::Unknown => StepStatus::Unknown,
                    _ => anyhow::bail!("run is not failed or unknown"),
                };
                let result = run.steps.get(run.cursor).filter(|result| {
                    result.id == step_id && result.status == expected_status
                });
                ensure!(
                    run.workflow
                        .steps
                        .get(run.cursor)
                        .is_some_and(|step| step.id == step_id),
                    "stepId does not match current step"
                );
                let result = result.context("stepId does not match current failed or unknown result")?;
                if run.status == RunStatus::Unknown {
                    ensure!(
                        acknowledge_unknown,
                        "acknowledgeUnknown must be true to rerun a step with an unknown outcome"
                    );
                    ensure!(
                        expected_execution_id.is_some() && expected_execution_id == result.execution_id,
                        "expectedExecutionId does not match current unknown attempt; refresh the run before rerunning"
                    );
                }
                run.steps.truncate(run.cursor);
                run.error = None;
                run.approve_all = false;
                run.status = RunStatus::Running;
                kernel.advance(&mut run, false).await?;
                Ok(run)
            })
            .await
    }
    pub async fn archive(&self, id: &str) -> Result<Run> {
        let lock = self.run_lock(id).await;
        let _guard = lock.lock().await;
        let mut run = self.run(id)?;
        ensure!(run.status != RunStatus::Running, "run is running");
        run.status = RunStatus::Archived;
        self.persist(&run)?;
        Ok(run)
    }
    pub async fn quick_action(
        self: &Arc<Self>,
        id: &str,
        instance_id: &str,
        action_id: &str,
        params: Value,
    ) -> Result<Run> {
        let kernel = self.clone();
        let (id, instance_id, action_id) =
            (id.to_owned(), instance_id.to_owned(), action_id.to_owned());
        self.operations
            .run(async move {
                kernel
                    .quick_action_inner(&id, &instance_id, &action_id, params)
                    .await
            })
            .await
    }
    async fn quick_action_inner(
        &self,
        id: &str,
        instance_id: &str,
        action_id: &str,
        params: Value,
    ) -> Result<Run> {
        let lock = self.run_lock(id).await;
        let _guard = lock.lock().await;
        let mut run = self.run(id)?;
        ensure!(run.status != RunStatus::Archived, "run archived");
        run.quick_actions.push(QuickActionRecord {
            execution_id: Uuid::new_v4().to_string(),
            status: QuickActionStatus::Running,
            instance_id: instance_id.into(),
            action_id: action_id.into(),
            params: params.clone(),
            result: None,
            error: None,
        });
        self.persist(&run)?;
        let result = self
            .execute(&mut run, instance_id, action_id, params.clone(), true)
            .await;
        let status = match &result {
            Ok(_) => QuickActionStatus::Completed,
            Err(e) if e.is::<crate::process::UnknownExecution>() => QuickActionStatus::Unknown,
            Err(_) => QuickActionStatus::Failed,
        };
        let (output, error) = match result {
            Ok(out) => {
                run.artifacts.extend(out.artifacts.clone());
                (Some(out), None)
            }
            Err(e) => (None, Some(e.to_string())),
        };
        let execution_id = run
            .quick_actions
            .last()
            .expect("quick action record should have been appended before execution")
            .execution_id
            .clone();
        *run.quick_actions
            .last_mut()
            .expect("quick action record should survive execution") = QuickActionRecord {
            execution_id,
            status,
            instance_id: instance_id.into(),
            action_id: action_id.into(),
            params,
            result: output,
            error,
        };
        self.persist(&run)?;
        Ok(run)
    }
}

#[cfg(test)]
mod log_tests {
    use super::*;
    #[test]
    fn accumulated_logs_have_count_and_byte_limits() {
        assert!(log_fits(&[], "hello"));
        assert!(!log_fits(&vec![String::new(); MAX_RUN_LOGS], ""));
        assert!(!log_fits(&["x".repeat(MAX_RUN_LOG_BYTES)], "x"));
        assert!(!log_fits(&[], &"x".repeat(MAX_RUN_LOG_BYTES + 1)));
        assert!(log_fits(&[], &"x".repeat(MAX_RUN_LOG_BYTES)));
    }
}
