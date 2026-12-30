//! Requeue missing publications without refreezing inputs or deleting evidence.
use super::{Admission, Run};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json,
    extract::{Path, State, rejection::PathRejection},
    http::{HeaderMap, StatusCode},
};
use uuid::Uuid;

pub(super) async fn resume(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<(String, Uuid)>, PathRejection>,
) -> Result<Json<Run>, ApiError> {
    let Path((mechanism, id)) = path
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid evaluation run"))?;
    let admission = Admission::begin(&state, &actor, &headers, &mechanism).await?;
    admission.resume(id).await.map(Json)
}

impl Admission<'_> {
    async fn resume(mut self, id: Uuid) -> Result<Run, ApiError> {
        let tx = &mut self.tx;
        let mechanism = self.mechanism;
        let (status, _) = super::lock_state(tx, mechanism, id)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Benchmark not found"))?;
        if status != "cancelled" {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Only a cancelled benchmark can be resumed",
            ));
        }
        // The run lock serializes resume with rejudgment, claim and cancellation.
        // Preserve scores and the original budget even if the worker has finished
        // publishing every candidate and only judgment remains.
        let run = sqlx::query_as::<_, Run>(concat!(
            "WITH resumed AS (
                 UPDATE lab_judgment_campaigns SET status='queued',finished_at=NULL,
                    updated_at=clock_timestamp(),updated_by=$2
                 WHERE id=(SELECT id FROM lab_judgment_campaigns WHERE run_id=$1 AND deleted_at IS NULL
                           ORDER BY sequence DESC LIMIT 1 FOR UPDATE)
             )
             UPDATE lab_evaluation_runs r SET status='queued',
               phase=CASE WHEN completed_cases<total_cases THEN 'execution' ELSE 'judgment' END,
               cancel_requested=false,finished_at=NULL,lease_token=NULL,lease_expires_at=NULL,
               updated_at=clock_timestamp(),updated_by=$2
             WHERE id=$1 RETURNING ",
            include_str!("../run_columns.sql")
        ))
        .bind(id)
        .bind(self.user)
        .fetch_one(&mut **tx)
        .await?;
        self.queue(run).await
    }
}

#[cfg(test)]
#[path = "../../tests/datasets/runs/resume/mod.rs"]
mod tests;
