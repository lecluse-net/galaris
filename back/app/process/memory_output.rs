//! Render an external Process result for the private Memory projection.
use super::export::sanitize;
use crate::core::editorial::redact_secrets;
use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(FromRow)]
pub(crate) struct MemoryDefinition {
    pub(crate) owner: Option<i32>,
    pub(crate) label: String,
    pub(crate) description: Option<String>,
}

#[derive(FromRow)]
pub(crate) struct MemoryRun {
    pub(crate) process_id: i32,
    pub(crate) launcher_agent_id: i32,
    pub(crate) label: Option<String>,
    pub(crate) output: Value,
}

// Hold the source lock through Dream's projection transaction. A reassignment
// or deletion must not race publication of an obsolete private memory.
pub(crate) async fn memory_definition(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<MemoryDefinition>, sqlx::Error> {
    sqlx::query_as(
        "SELECT CASE WHEN code IS NULL THEN agent_id END AS owner,label,description
         FROM public.process_definitions WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(crate) async fn memory_run(
    db: &mut PgConnection,
    id: Uuid,
) -> Result<Option<MemoryRun>, sqlx::Error> {
    sqlx::query_as(
        "SELECT process_id,launcher_agent_id,launch_snapshot->>'process_label' AS label,output
         FROM public.process_runs WHERE id=$1 AND deleted_at IS NULL AND status='success'
         AND engine_code<>'galaris' AND output IS NOT NULL AND output<>'null'::jsonb FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Keep every successful source that still exists for this owner.
pub(crate) const AVAILABLE_SUCCESSES: &str =
    "SELECT 'process_run:'||id::text AS reference FROM public.process_runs
     WHERE launcher_agent_id=$1 AND process_id=$2 AND status='success' AND deleted_at IS NULL";

const OMITTED: &str = "[sensitive output omitted]";

/// Redact structured fields, then redact credentials embedded in free text.
pub(crate) fn memory_output(value: &Value) -> String {
    let Ok(mut cleaned) = sanitize(value.clone(), false) else {
        return OMITTED.into();
    };
    cleaned.sort_all_objects();
    let Ok(serialized) = serde_json::to_string_pretty(&cleaned) else {
        return OMITTED.into();
    };
    let Some(safe) = redact_secrets(&serialized) else {
        return OMITTED.into();
    };
    safe
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn process_memory_output_masks_nested_credentials_and_inline_material() {
        let output = json!({
            "report": "Published report. password=synthetic, Bearer synthetic-value",
            "details": [{" Callback-Token ": "synthetic", "credentials": {"name": "synthetic"}}],
        });
        assert_eq!(
            memory_output(&output),
            r#"{
  "details": [
    {
      " Callback-Token ": "***",
      "credentials": "***"
    }
  ],
  "report": "Published report. password=[redacted], Bearer [redacted]"
}"#
        );
        assert_eq!(
            memory_output(&json!({"note": "-----BEGIN OPENSSH PRIVATE KEY-----"})),
            OMITTED
        );
    }

    #[test]
    fn process_memory_output_keeps_long_multibyte_text_after_redaction() {
        let report = "🌿".repeat(12_001);
        let text = memory_output(&json!({"api-key":"synthetic","report":report}));
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["api-key"], "***");
        assert_eq!(parsed["report"], report);
    }
}
