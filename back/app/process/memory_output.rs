//! Render an external Process result for the private Memory projection.
use super::export::sanitize_bounded;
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

/// Memory's retention pass ranks all successes, even those without output.
pub(crate) const RECENT_SUCCESSES: &str =
    "SELECT 'process_run:'||id::text AS reference FROM public.process_runs
     WHERE launcher_agent_id=$1 AND process_id=$2 AND status='success' AND deleted_at IS NULL
     ORDER BY finished_at DESC NULLS LAST,created_at DESC,id DESC LIMIT 20";

const LIMIT: usize = 12_000;
const OMITTED: &str = "[sensitive output omitted]";

/// Redact structured fields before taking a byte preview. The final limit
/// applies to characters after indentation and free-text redaction.
pub(crate) fn memory_output(value: &Value) -> String {
    let Ok(mut cleaned) = sanitize_bounded(value.clone(), false, LIMIT) else {
        return OMITTED.into();
    };
    cleaned.sort_all_objects();
    let Ok(serialized) = serde_json::to_string_pretty(&cleaned) else {
        return OMITTED.into();
    };
    let Some(safe) = redact_secrets(&serialized) else {
        return OMITTED.into();
    };
    let mut chars = safe.char_indices();
    if let Some((cut, _)) = chars.nth(LIMIT - 1)
        && chars.next().is_some()
    {
        return format!("{}…", safe[..cut].trim_end());
    }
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
    fn process_memory_output_bounds_utf8_before_rendering_and_characters_after() {
        let preview = memory_output(&json!({"api-key":"synthetic","report":"🌿".repeat(4_000)}));
        let parsed: Value = serde_json::from_str(&preview).unwrap();
        assert_eq!(parsed["_truncated"], true);
        let text = parsed["preview"].as_str().unwrap();
        assert!(text.contains("***") && !text.contains("synthetic"));
        assert!(text.ends_with("🌿...(truncated)"));
        assert!(!text.contains('�'));

        let exact = memory_output(&json!("x".repeat(LIMIT - 2)));
        assert_eq!(exact.chars().count(), LIMIT);
        assert!(exact.ends_with('"'));
        let long = memory_output(&json!({"report":"x".repeat(LIMIT)}));
        assert_eq!(long.chars().count(), LIMIT);
        assert!(long.ends_with('…'));
    }
}
