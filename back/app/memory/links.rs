//! Manual graph links preserve the first author's identity and metadata on replay.
use crate::core::{editorial::safe_text, http::ApiError};
use axum::http::StatusCode;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgConnection;
use std::sync::LazyLock;
use uuid::Uuid;

pub(super) fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Memory link.")
}

#[derive(Deserialize)]
pub(super) struct Link {
    pub source_item_id: Uuid,
    pub target_item_id: Uuid,
    pub relation_type: String,
    #[serde(default = "certain", deserialize_with = "confidence")]
    pub confidence: f64,
    #[serde(default, deserialize_with = "suggested")]
    pub suggested: bool,
    #[serde(default = "empty")]
    pub metadata: Value,
}

fn certain() -> f64 {
    1.0
}

// Keep the input forms accepted by ManualMemoryLinkCreate during coexistence.
fn confidence<'de, D: serde::Deserializer<'de>>(input: D) -> Result<f64, D::Error> {
    match Value::deserialize(input)? {
        Value::Bool(v) => Some(if v { 1.0 } else { 0.0 }),
        Value::Number(v) => v.as_f64(),
        Value::String(v) => v.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| serde::de::Error::custom("Invalid confidence"))
}

fn suggested<'de, D: serde::Deserializer<'de>>(input: D) -> Result<bool, D::Error> {
    match Value::deserialize(input)? {
        Value::Bool(v) => Some(v),
        Value::Number(v) => match v.as_f64() {
            Some(0.0) => Some(false),
            Some(1.0) => Some(true),
            _ => None,
        },
        Value::String(v) => match v.to_ascii_lowercase().as_str() {
            "1" | "y" | "yes" | "t" | "true" | "on" => Some(true),
            "0" | "n" | "no" | "f" | "false" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
    .ok_or_else(|| serde::de::Error::custom("Invalid suggested flag"))
}

fn empty() -> Value {
    serde_json::json!({})
}

impl Link {
    pub(super) async fn persist(
        &self,
        db: &mut PgConnection,
        agent: Option<i32>,
        editor: i32,
    ) -> Result<Option<(Value, bool)>, sqlx::Error> {
        sqlx::query("SELECT id FROM public.memory_items WHERE id IN ($1,$2) ORDER BY id FOR SHARE")
            .bind(self.source_item_id)
            .bind(self.target_item_id)
            .fetch_all(&mut *db)
            .await?;
        // The existing receipt and the insert share a repeatable-read
        // snapshot. A concurrent insert still triggers the caller's retry.
        sqlx::query_as(
            "WITH added AS (
                INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,confidence,
                    suggested,created_by_agent_id,metadata,created_by,updated_by)
                VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,$8,$8)
                ON CONFLICT (source_item_id,target_item_id,relation_type) DO NOTHING
                RETURNING *
             ), previous AS (
                SELECT * FROM public.memory_links
                WHERE source_item_id=$1 AND target_item_id=$2 AND relation_type=$3
                  AND deleted_at IS NULL FOR SHARE
             )
             SELECT jsonb_build_object('id',id,'source_item_id',source_item_id,'target_item_id',target_item_id,
                'relation_type',relation_type,'confidence',confidence,'suggested',suggested,
                'created_by_agent_id',created_by_agent_id,'metadata',metadata,'created_at',created_at),created
             FROM (SELECT added.*,true AS created FROM added
                   UNION ALL SELECT previous.*,false FROM previous) edge",
        )
        .bind(self.source_item_id)
        .bind(self.target_item_id)
        .bind(&self.relation_type)
        .bind(self.confidence)
        .bind(self.suggested)
        .bind(agent)
        .bind(&self.metadata)
        .bind(editor)
        .fetch_optional(db)
        .await
    }

    pub(super) fn validate(&self) -> Result<(), ApiError> {
        if self.source_item_id == self.target_item_id
            || !(0.0..=1.0).contains(&self.confidence)
            || !self.metadata.is_object()
            || !matches!(
                self.relation_type.as_str(),
                "related_to"
                    | "supports"
                    | "contradicts"
                    | "depends_on"
                    | "precedes"
                    | "supersedes"
            )
        {
            return Err(invalid());
        }
        if !safe(&self.metadata) {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Memory metadata contains credential-like material; redact it before storing.",
            ));
        }
        Ok(())
    }
}

static SECRET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:api[_ -]?key|password|passwd|token|secret)$").unwrap());

fn placeholder(value: &Value) -> bool {
    match value {
        Value::String(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "" | "[redacted]" | "<redacted>" | "***" | "xxxxx" | "example"
        ),
        Value::Bool(v) => !*v,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::Array(values) => values.is_empty(),
        Value::Object(entries) => entries.is_empty(),
        Value::Null => true,
    }
}

fn safe(value: &Value) -> bool {
    match value {
        Value::String(s) => !s.contains('\0') && safe_text(s),
        Value::Array(values) => values.iter().all(safe),
        Value::Object(entries) => entries.iter().all(|(key, value)| {
            !key.contains('\0')
                && (!SECRET.is_match(key.trim()) || placeholder(value))
                && safe(value)
        }),
        _ => true,
    }
}
