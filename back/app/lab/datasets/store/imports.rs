//! A capture can be much larger than its editable fields. Return the typed
//! case from the insert once, without a second trip for a tool receipt.
use super::{Case, PgConnection, Uuid, Value};
use serde_json::json;

pub(in crate::app::lab) type Target = (Uuid, i32, String, Value, Value);

pub(in crate::app::lab) async fn lock_topic(
    db: &mut PgConnection,
    dataset: Uuid,
) -> Result<Option<(i32, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT revision,parameters='{}'::jsonb FROM lab_evaluation_datasets
         WHERE id=$1 AND mechanism='topic_classification' AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(dataset)
    .fetch_optional(db)
    .await
}

pub(in crate::app::lab) async fn lock_target(
    db: &mut PgConnection,
    dataset: Uuid,
    mechanism: &str,
) -> Result<Option<Target>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,revision,name,parameters,configuration FROM lab_evaluation_datasets
         WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(dataset)
    .bind(mechanism)
    .fetch_optional(db)
    .await
}

/// The caller has already pinned the parent. Bind restoration to the same
/// dataset and, for delegated edits, the explicitly approved case revision.
pub(in crate::app::lab::datasets) async fn lock_capture(
    db: &mut PgConnection,
    id: Uuid,
    mechanism: &str,
    dataset: Option<Uuid>,
    revision: Option<i64>,
) -> Result<Option<(Target, Value)>, sqlx::Error> {
    let row = sqlx::query_as::<_, (Uuid, i32, String, Value, Value, Value)>(
        "SELECT d.id,d.revision,d.name,d.parameters,d.configuration,c.source_capture
         FROM lab_evaluation_cases c JOIN lab_evaluation_datasets d ON d.id=c.dataset_id
         WHERE c.id=$1 AND d.mechanism=$2 AND ($3::uuid IS NULL OR c.dataset_id=$3)
           AND ($4::bigint IS NULL OR c.revision=$4) AND c.deleted_at IS NULL
           AND d.deleted_at IS NULL FOR UPDATE OF c FOR SHARE OF d",
    )
    .bind(id)
    .bind(mechanism)
    .bind(dataset)
    .bind(revision)
    .fetch_optional(db)
    .await?;
    Ok(row
        .map(|(id, rev, name, params, config, capture)| ((id, rev, name, params, config), capture)))
}

pub(in crate::app::lab) struct CapturedCase {
    pub name: String,
    pub input: Value,
    pub output: Value,
    pub reference: Value,
    pub captured: Value,
    pub readiness: &'static str,
    pub work: Option<Uuid>,
    pub revision: Option<i32>,
}

impl CapturedCase {
    pub(in crate::app::lab) fn message_range(
        name: String,
        (input, output, captured): (Value, Value, Value),
    ) -> Self {
        Self {
            name,
            input,
            output,
            reference: json!({"source_kind":"messenger_message_range"}),
            captured,
            readiness: "draft",
            work: None,
            revision: None,
        }
    }

    pub(in crate::app::lab) async fn insert(
        self,
        db: &mut PgConnection,
        dataset: Uuid,
        mechanism: &str,
        creator: Option<i32>,
    ) -> Result<Option<Case>, sqlx::Error> {
        // Range captures also record the human who selected the messages.
        // MCP records the agent separately on its command and passes None.
        let updated_by = if self.reference["source_kind"] == "messenger_message_range" {
            creator
        } else {
            None
        };
        sqlx::query_as(
            "INSERT INTO lab_evaluation_cases
                 (id,dataset_id,name,enabled,readiness,input_data,expected_output,reference,
                  source_capture,source_work_id,source_work_revision,created_by,updated_by)
             SELECT gen_random_uuid(),id,$3,true,$4,$5,$6,$7,$8,$9,$10,$11,$12
             FROM lab_evaluation_datasets WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL
             FOR SHARE RETURNING *",
        )
        .bind(dataset)
        .bind(mechanism)
        .bind(self.name)
        .bind(self.readiness)
        .bind(self.input)
        .bind(self.output)
        .bind(self.reference)
        .bind(self.captured)
        .bind(self.work)
        .bind(self.revision)
        .bind(creator)
        .bind(updated_by)
        .fetch_optional(db)
        .await
    }
}
