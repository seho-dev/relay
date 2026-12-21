use super::{model::Workflow, Kernel};
use anyhow::{ensure, Result};
use std::collections::HashSet;
use uuid::Uuid;

impl Kernel {
    pub fn workflows(&self) -> Result<Vec<Workflow>> {
        self.store.list("workflows")
    }
    pub fn save_workflow(&self, mut workflow: Workflow, create: bool) -> Result<Workflow> {
        if create && workflow.id.is_empty() {
            workflow.id = Uuid::new_v4().to_string();
        }
        ensure!(
            !workflow.id.is_empty() && !workflow.name.trim().is_empty(),
            "id and name required"
        );
        ensure!(
            create != self.workflows()?.iter().any(|w| w.id == workflow.id),
            "workflow existence conflict"
        );
        let mut ids = HashSet::new();
        for step in &workflow.steps {
            ensure!(
                !step.id.is_empty() && ids.insert(&step.id),
                "step ids must be nonempty and unique"
            );
            let instance = self.instance_plain(&step.instance_id)?;
            ensure!(
                self.plugin(&instance.plugin_id)?
                    .describe()
                    .actions
                    .iter()
                    .any(|a| a.id == step.action_id),
                "unknown action"
            );
        }
        if let Some(trigger) = &workflow.trigger {
            let instance = self.instance_plain(&trigger.instance_id)?;
            ensure!(
                self.plugin(&instance.plugin_id)?
                    .describe()
                    .triggers
                    .iter()
                    .any(|t| t.id == trigger.trigger_id),
                "unknown trigger"
            );
        }
        self.store.put("workflows", &workflow.id, &workflow)?;
        Ok(workflow)
    }
    pub fn delete_workflow(&self, id: &str) -> Result<()> {
        self.store.delete("workflows", id)
    }
}
