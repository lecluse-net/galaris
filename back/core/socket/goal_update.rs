//! Re-read the current Goal and audience after its transaction commits.

use crate::{
    SocketHub,
    document_update::{ResourceEventProjection, canonical_uuid},
};

pub(crate) const CHANNEL: &str = "galaris_goal_forced_task";
const GOAL_READ: &[&str] = &["GOAL_ACCESS", "GOAL_EDIT"];

pub type GoalEventProjection = ResourceEventProjection;

impl SocketHub {
    pub(crate) async fn emit_goal_update(
        &self,
        project: GoalEventProjection,
        payload: Option<String>,
    ) {
        if let Some(goal) = payload.as_deref().filter(|goal| canonical_uuid(goal)) {
            self.emit_resource_wakeup("goal.update", GOAL_READ, project, Some(goal))
                .await;
        }
    }
}
