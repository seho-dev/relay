use super::{
    model::{Event, ExecutionMode, QuickActionRecord, Run, StepResult},
    template, Kernel,
};
use anyhow::{anyhow, ensure, Context, Result};
use relay_sdk::{ExecuteContext, ExecuteOutput, TriggerEvent};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use uuid::Uuid;

impl Kernel {
    pub fn runs(&self) -> Result<Vec<Run>> {
        self.store.list("runs")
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
            run_id: run.id.clone(),
            kind: "state".into(),
            data: json!({"status":run.status,"cursor":run.cursor}),
        });
        Ok(())
    }
    pub async fn start_run(self: &Arc<Self>, workflow_id: &str, trigger: Value) -> Result<Run> {
        let workflow = self.store.get("workflows", workflow_id)?;
        let mut run = Run {
            id: Uuid::new_v4().to_string(),
            workflow,
            trigger,
            status: "running".into(),
            cursor: 0,
            approve_all: false,
            resolved_config: None,
            steps: vec![],
            artifacts: vec![],
            logs: vec![],
            quick_actions: vec![],
            error: None,
        };
        let lock = self.run_lock(&run.id).await;
        let _guard = lock.lock().await;
        self.persist(&run)?;
        self.advance(&mut run, false).await?;
        Ok(run)
    }
    pub(super) async fn dispatch(self: &Arc<Self>, event: TriggerEvent) -> Result<()> {
        if !self.instance_plain(&event.instance_id)?.enabled {
            return Ok(());
        }
        for workflow in self.workflows()? {
            if workflow.enabled
                && workflow.trigger.as_ref().is_some_and(|t| {
                    t.instance_id == event.instance_id && t.trigger_id == event.trigger_id
                })
            {
                self.start_run(&workflow.id, event.payload.clone()).await?;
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
        jsonschema::validate(schema, &params).map_err(|e| anyhow!(e.to_string()))?;
        let (log_tx, mut log_rx) = mpsc::channel(64);
        let future = plugin.execute(ExecuteContext {
            instance_id: instance_id.into(),
            instance_config: instance.config,
            action_id: action_id.into(),
            params,
            artifacts: run.artifacts.clone(),
            log_tx,
        });
        tokio::pin!(future);
        let result;
        loop {
            tokio::select! {
                output = &mut future => { result = output; break; }
                Some(log) = log_rx.recv() => { self.log(run, log)?; }
            }
        }
        while let Ok(log) = log_rx.try_recv() {
            self.log(run, log)?;
        }
        result
    }
    fn log(&self, run: &mut Run, log: String) -> Result<()> {
        run.logs.push(log.clone());
        self.store.put("runs", &run.id, run)?;
        let _ = self.events.send(Event {
            run_id: run.id.clone(),
            kind: "log".into(),
            data: json!(log),
        });
        Ok(())
    }
    async fn advance(&self, run: &mut Run, approve_current: bool) -> Result<()> {
        if let Err(error) = self.advance_steps(run, approve_current).await {
            run.status = "failed".into();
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
                            status: "skipped".into(),
                            resolved_config: Value::Null,
                            output: Value::Null,
                        });
                        run.cursor += 1;
                        self.persist(run)?;
                        continue;
                    }
                }
                run.resolved_config = Some(template::resolve(&step.params, &context)?);
            }
            if step.execution_mode == ExecutionMode::Manual && !run.approve_all && !approve_current
            {
                run.status = "waiting_approval".into();
                return Ok(());
            }
            approve_current = false;
            run.status = "running".into();
            self.persist(run)?;
            let params = run.resolved_config.clone().unwrap();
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
            run.steps.push(StepResult {
                id: step.id,
                status: "completed".into(),
                resolved_config: params,
                output: output.output,
            });
            run.resolved_config = None;
            run.cursor += 1;
            self.persist(run)?;
        }
        run.status = "completed".into();
        Ok(())
    }
    fn ensure_manual_step(run: &Run, step_id: &str) -> Result<()> {
        ensure!(
            run.status == "waiting_approval",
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
    pub async fn resume(&self, id: &str, step_id: &str, mode: &str) -> Result<Run> {
        ensure!(mode == "step" || mode == "all", "mode must be step or all");
        let lock = self.run_lock(id).await;
        let _guard = lock.lock().await;
        let mut run = self.run(id)?;
        Self::ensure_manual_step(&run, step_id)?;
        run.approve_all = mode == "all";
        self.advance(&mut run, true).await?;
        Ok(run)
    }
    pub async fn archive(&self, id: &str) -> Result<Run> {
        let lock = self.run_lock(id).await;
        let _guard = lock.lock().await;
        let mut run = self.run(id)?;
        ensure!(run.status != "running", "run is running");
        run.status = "archived".into();
        self.persist(&run)?;
        Ok(run)
    }
    pub async fn quick_action(
        &self,
        id: &str,
        instance_id: &str,
        action_id: &str,
        params: Value,
    ) -> Result<Run> {
        let lock = self.run_lock(id).await;
        let _guard = lock.lock().await;
        let mut run = self.run(id)?;
        ensure!(run.status != "archived", "run archived");
        let result = self
            .execute(&mut run, instance_id, action_id, params.clone(), true)
            .await;
        let (output, error) = match result {
            Ok(out) => {
                run.artifacts.extend(out.artifacts.clone());
                (Some(out), None)
            }
            Err(e) => (None, Some(e.to_string())),
        };
        run.quick_actions.push(QuickActionRecord {
            instance_id: instance_id.into(),
            action_id: action_id.into(),
            params,
            result: output,
            error,
        });
        self.persist(&run)?;
        Ok(run)
    }
}
