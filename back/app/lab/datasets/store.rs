//! HTTP and MCP edit the same durable datasets. The caller authorizes the
//! mechanism and locks the parent before the cases. No payload survives
//! the request or bypasses a transaction.
use super::{Dataset, cases::Case, create::Template};
use futures_util::TryStreamExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

pub(in crate::app::lab) mod imports;

/// HTTP already uses a read-only snapshot. An approved preview needs a
/// live parent lock in the caller's transaction, including empty inputs.
pub(super) async fn preview(
    db: &mut PgConnection,
    mechanism: &str,
    id: Uuid,
    lock: bool,
) -> Result<Option<(Value, Value, Option<String>)>, sqlx::Error> {
    let lock = if lock { " FOR SHARE" } else { "" };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT configuration,parameters,CASE WHEN $3 THEN prompt_suffix END
         FROM lab_evaluation_datasets WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL{lock}"
    )))
    .bind(id)
    .bind(mechanism)
    .bind(mechanism.ends_with("_executor"))
    .fetch_optional(db)
    .await
}

/// Check the exact mechanism even when the subsequent page is empty.
/// Importers also use this before source I/O, then lock again for the write.
pub(in crate::app::lab) async fn require_dataset(
    db: &mut PgConnection,
    mechanism: &str,
    id: Uuid,
    headers: &axum::http::HeaderMap,
) -> Result<(), crate::core::http::ApiError> {
    sqlx::query(
        "SELECT id FROM lab_evaluation_datasets
         WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(mechanism)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| super::missing_dataset(headers))?;
    Ok(())
}

pub(in crate::app::lab) async fn lock_dataset(
    db: &mut PgConnection,
    mechanism: &str,
    target: Uuid,
    by_case: bool,
) -> Result<Option<(Uuid, i32)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,revision FROM lab_evaluation_datasets
         WHERE id=CASE WHEN $3 THEN (SELECT dataset_id FROM lab_evaluation_cases
                                     WHERE id=$1 AND deleted_at IS NULL) ELSE $1 END
           AND mechanism=$2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(target)
    .bind(mechanism)
    .bind(by_case)
    .fetch_optional(db)
    .await
}

// Hash in lock order. A clone or deletion can involve the entire dataset,
// while a single case command binds just that case's revision.
pub(super) async fn lock_revisions(
    db: &mut PgConnection,
    dataset: Uuid,
    case: Option<Uuid>,
) -> Result<(Option<i32>, String), sqlx::Error> {
    let mut stamp = Sha256::new();
    let mut version = None;
    let mut rows = sqlx::query_as::<_, (Uuid, i32)>(
        "SELECT id,revision FROM lab_evaluation_cases WHERE dataset_id=$1
         AND deleted_at IS NULL AND ($2::uuid IS NULL OR id=$2) ORDER BY id FOR UPDATE",
    )
    .bind(dataset)
    .bind(case)
    .fetch(db);
    while let Some((id, revision)) = rows.try_next().await? {
        if case.is_some() {
            version = Some(revision);
        }
        stamp.update(id.as_bytes());
        stamp.update(revision.to_be_bytes());
    }
    Ok((version, hex::encode(stamp.finalize())))
}

// This statement must follow the parent lock. Admission, resume and
// rejudgment hold FOR SHARE and may have committed while we waited.
pub(super) async fn has_active_runs(db: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM lab_evaluation_runs WHERE dataset_id=$1
         AND deleted_at IS NULL AND status IN ('queued','running'))",
    )
    .bind(id)
    .fetch_one(db)
    .await
}

pub(super) async fn retire_dataset(
    db: &mut PgConnection,
    id: Uuid,
    user: Option<i32>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH retired AS (
             UPDATE lab_evaluation_datasets SET deleted_at=now(),deleted_by=$2,revision=revision+1
             WHERE id=$1 AND deleted_at IS NULL RETURNING id
         )
         UPDATE lab_evaluation_cases SET deleted_at=now(),deleted_by=$2,revision=revision+1
         WHERE dataset_id IN (SELECT id FROM retired) AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(user)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn retire_case(
    db: &mut PgConnection,
    id: Uuid,
    dataset: Option<Uuid>,
    user: Option<i32>,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE lab_evaluation_cases SET deleted_at=now(),deleted_by=$3,revision=revision+1
         WHERE id=$1 AND ($2::uuid IS NULL OR dataset_id=$2) AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(dataset)
    .bind(user)
    .execute(db)
    .await?
    .rows_affected()
        == 1)
}

pub(super) struct NewDataset<'a> {
    pub mechanism: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    pub purpose: &'a str,
    pub suffix: Option<&'a str>,
    pub configuration: &'a Value,
    pub parameters: &'a Value,
}

impl NewDataset<'_> {
    pub(super) async fn insert(
        self,
        db: &mut PgConnection,
        user: Option<i32>,
    ) -> Result<Dataset, sqlx::Error> {
        sqlx::query_as(
            "INSERT INTO lab_evaluation_datasets
                (id,mechanism,name,description,purpose,prompt_suffix,configuration,parameters,created_by)
             VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,$8)
             RETURNING *,0::bigint AS case_count,0::bigint AS ready_case_count",
        )
        .bind(self.mechanism)
        .bind(self.name)
        .bind(self.description)
        .bind(self.purpose)
        .bind(self.suffix)
        .bind(self.configuration)
        .bind(self.parameters)
        .bind(user)
        .fetch_one(db)
        .await
    }
}

#[derive(Default)]
pub(super) struct DatasetPatch<'a> {
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
    pub purpose: Option<&'a str>,
    pub suffix: Option<Option<&'a str>>,
    pub configuration: Option<&'a Value>,
    pub parameters: Option<&'a Value>,
}

impl DatasetPatch<'_> {
    pub(super) async fn save(
        self,
        db: &mut PgConnection,
        id: Uuid,
        user: Option<i32>,
    ) -> Result<Dataset, sqlx::Error> {
        let mut row: Dataset = sqlx::query_as(include_str!("update_dataset.sql"))
            .bind(id)
            .bind(self.name)
            .bind(self.description)
            .bind(self.purpose)
            .bind(self.suffix.is_some())
            .bind(self.suffix.flatten())
            .bind(self.parameters)
            .bind(self.configuration)
            .bind(user)
            .fetch_one(db)
            .await?;
        if row.mechanism == "dispatcher" {
            row.prompt_suffix = None;
        }
        Ok(row)
    }
}

pub(super) async fn insert_case(
    db: &mut PgConnection,
    mechanism: &str,
    dataset: Uuid,
    name: &str,
    template: &Template,
    user: Option<i32>,
) -> Result<Option<Case>, sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO lab_evaluation_cases
             (id,dataset_id,name,readiness,input_data,expected_output,created_by)
         SELECT gen_random_uuid(),id,$3,'draft',$4,$5,$6 FROM lab_evaluation_datasets
         WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL FOR SHARE RETURNING *",
    )
    .bind(dataset)
    .bind(mechanism)
    .bind(name)
    .bind(&template.input_data)
    .bind(&template.expected_output)
    .bind(user)
    .fetch_optional(db)
    .await
}

pub(super) async fn duplicate_case(
    db: &mut PgConnection,
    mechanism: &str,
    id: Uuid,
    dataset: Option<Uuid>,
    user: Option<i32>,
) -> Result<Option<Case>, sqlx::Error> {
    // The HTTP editor fills omitted legacy fields. MCP copies the original
    // JSON verbatim and records its agent on the command.
    sqlx::query_as(
        "INSERT INTO lab_evaluation_cases(id,dataset_id,derived_from_case_id,source_work_id,
             source_work_revision,name,enabled,readiness,categories,input_data,expected_output,
             reference,source_capture,created_by)
         SELECT gen_random_uuid(),c.dataset_id,c.id,c.source_work_id,c.source_work_revision,
             left(c.name,393) || ' — copy',c.enabled,c.readiness,c.categories,
             CASE WHEN $3::integer IS NULL THEN c.input_data
                  ELSE jsonb_build_object('context','{}'::jsonb) || c.input_data END,
             CASE WHEN $3 IS NOT NULL AND $4='dispatcher' THEN
                 jsonb_build_object('reasoning','','language','en','organization',NULL,
                                    'clarification_questions','[]'::jsonb) || c.expected_output
                 ELSE c.expected_output END,
             c.reference,c.source_capture,$3
         FROM lab_evaluation_cases c JOIN lab_evaluation_datasets d ON d.id=c.dataset_id
         WHERE c.id=$1 AND ($2::uuid IS NULL OR c.dataset_id=$2) AND c.deleted_at IS NULL
           AND d.mechanism=$4 AND d.deleted_at IS NULL FOR SHARE OF c RETURNING *",
    )
    .bind(id)
    .bind(dataset)
    .bind(user)
    .bind(mechanism)
    .fetch_optional(db)
    .await
}

pub(super) async fn clone_dataset(
    db: &mut PgConnection,
    source: Uuid,
    name: &str,
    configuration: &Value,
) -> Result<Dataset, sqlx::Error> {
    // Let PostgreSQL copy the corpus. Count the inserted rows directly,
    // without re-reading the new dataset and all its cases.
    let mut row: Dataset = sqlx::query_as(
        "WITH parent AS (
             INSERT INTO lab_evaluation_datasets
                 (id,mechanism,name,description,purpose,prompt_suffix,configuration,parameters)
             SELECT gen_random_uuid(),mechanism,$2,description,purpose,prompt_suffix,$3,parameters
             FROM lab_evaluation_datasets WHERE id=$1 AND deleted_at IS NULL RETURNING *
         ), copied AS (
             INSERT INTO lab_evaluation_cases(id,dataset_id,derived_from_case_id,source_work_id,
                 source_work_revision,name,enabled,readiness,categories,input_data,expected_output,
                 reference,source_capture)
             SELECT gen_random_uuid(),p.id,c.id,c.source_work_id,c.source_work_revision,c.name,
                 c.enabled,c.readiness,c.categories,c.input_data,c.expected_output,c.reference,c.source_capture
             FROM lab_evaluation_cases c CROSS JOIN parent p
             WHERE c.dataset_id=$1 AND c.deleted_at IS NULL ORDER BY c.created_at,c.id
             RETURNING enabled,readiness
         ) SELECT parent.*,stats.* FROM parent CROSS JOIN (
             SELECT count(*) AS case_count,
                    count(*) FILTER(WHERE enabled AND readiness='ready') AS ready_case_count
             FROM copied
         ) stats",
    )
    .bind(source)
    .bind(name)
    .bind(configuration)
    .fetch_one(db)
    .await?;
    if row.mechanism == "dispatcher" {
        row.prompt_suffix = None;
    }
    Ok(row)
}

#[derive(sqlx::FromRow)]
pub(super) struct EditableCase {
    pub revision: i32,
    pub parameters: Value,
    pub input: Value,
    pub output: Value,
}

/// HTTP supplies complete replacements. MCP partial patches need the
/// previous pair for validation. Never read a capture just to edit a name.
pub(super) async fn lock_edit_case(
    db: &mut PgConnection,
    id: Uuid,
    mechanism: &str,
    dataset: Option<Uuid>,
    include_values: bool,
) -> Result<Option<EditableCase>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.revision,d.parameters,
                CASE WHEN $4 THEN c.input_data ELSE 'null'::jsonb END AS input,
                CASE WHEN $4 THEN c.expected_output ELSE 'null'::jsonb END AS output
         FROM lab_evaluation_cases c JOIN lab_evaluation_datasets d ON d.id=c.dataset_id
         WHERE c.id=$1 AND d.mechanism=$2 AND ($3::uuid IS NULL OR c.dataset_id=$3)
           AND c.deleted_at IS NULL AND d.deleted_at IS NULL FOR UPDATE OF c",
    )
    .bind(id)
    .bind(mechanism)
    .bind(dataset)
    .bind(include_values)
    .fetch_optional(db)
    .await
}

#[derive(Default)]
pub(super) struct CasePatch<'a> {
    pub name: Option<&'a str>,
    pub categories: Option<Value>,
    pub input: Option<Value>,
    pub output: Option<Value>,
    pub readiness: Option<&'a str>,
    pub enabled: Option<bool>,
    pub capture: Option<Value>,
}

impl CasePatch<'_> {
    pub(super) async fn save(
        self,
        db: &mut PgConnection,
        id: Uuid,
        user: Option<i32>,
    ) -> Result<Case, sqlx::Error> {
        sqlx::query_as(include_str!("update_case.sql"))
            .bind(id)
            .bind(self.name)
            .bind(self.categories)
            .bind(self.input)
            .bind(self.output)
            .bind(self.readiness)
            .bind(self.enabled)
            .bind(user)
            .bind(self.capture)
            .fetch_one(db)
            .await
    }
}
