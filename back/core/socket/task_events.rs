//! Commit-bound Task events. The Task domain owns visibility and projection.

use crate::{
    SocketHub,
    document_update::{ResourceEventProjection, canonical_uuid},
};

pub(crate) const CREATED: &str = "galaris_task_created";
pub(crate) const ARCHIVAL: &str = "galaris_task_archival";
const TASK_READ: &[&str] = &["TASK_ACCESS", "TASK_EDIT"];

#[derive(Clone, Copy)]
pub struct TaskEventProjections {
    pub visible: ResourceEventProjection,
    pub deleted: ResourceEventProjection,
    pub restored: ResourceEventProjection,
    pub stopped: ResourceEventProjection,
}

impl SocketHub {
    pub(crate) async fn emit_task_created(
        &self,
        projects: TaskEventProjections,
        payload: Option<String>,
    ) {
        if let Some(task) = payload.as_deref().filter(|task| canonical_uuid(task)) {
            self.emit_resource_wakeup("task.create", TASK_READ, projects.visible, Some(task))
                .await;
        }
    }

    pub(crate) async fn emit_task_archival(
        &self,
        projects: TaskEventProjections,
        payload: Option<String>,
    ) {
        // LISTEN has no event history. Reconnection is never a Task mutation.
        let Some((action, task)) = payload.as_deref().and_then(|value| value.split_once(':'))
        else {
            return;
        };
        if !canonical_uuid(task) {
            return;
        }
        let (event, project) = match action {
            "delete" => ("task.delete", projects.deleted),
            "restore" => ("task.restore", projects.restored),
            "update" => ("task.update", projects.visible),
            "stop" => ("task.update", projects.stopped),
            _ => return,
        };
        self.emit_resource_wakeup(event, TASK_READ, project, Some(task))
            .await;
    }
}
