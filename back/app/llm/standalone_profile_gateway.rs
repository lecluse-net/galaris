//! Public profile catalogue and exact text-tier selection, independent of HTTP.

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use serde_json::{Value, json};

// Match the public catalogue's declared order, including the compatibility
// alias. Selection reads the same assignment as discovery. No global, user,
// or default-fallback profile can replace the specified profile code.
const TIERS: &str = "CROSS JOIN LATERAL (VALUES
  (1,'text/ultra-low','chat', f.text_ultra_low_llm_id, f.text_ultra_low_reasoning_effort),
  (2,'text/low','chat', f.text_low_llm_id, f.text_low_reasoning_effort),
  (3,'text/standard','chat', f.text_standard_llm_id, f.text_standard_reasoning_effort),
  (4,'text/default','chat', f.text_standard_llm_id, f.text_standard_reasoning_effort),
  (5,'text/high','chat', f.text_high_llm_id, f.text_high_reasoning_effort),
  (6,'embedding/default','embedding', f.vector_llm_id, NULL),
  (7,'decision/default','decision', f.decision_llm_id, NULL)
) AS tier (ordinal, selector, capability, llm_id, effort)";

const ACTIVE_RESOURCES: &str = "JOIN public.llms l ON l.id=tier.llm_id AND l.deleted_at IS NULL
         JOIN public.llm_providers p ON p.id=l.llm_provider_id AND p.deleted_at IS NULL AND p.is_active";
const HAS_CAPABILITY: &str = "(l.primary_capability=tier.capability OR l.service_capabilities @> jsonb_build_array(tier.capability))";

pub async fn catalog(db: &mut PgConnection, include_decisions: bool) -> Result<Value, Error> {
    let sql = format!(
        "SELECT jsonb_build_object('object','list','data',coalesce(jsonb_agg(
             jsonb_build_object('id', f.code || '/' || tier.selector, 'object','model',
                 'created',0, 'owned_by','galaris', 'context_length', l.context_length)
                 ORDER BY f.code, tier.ordinal), '[]'::jsonb))
         FROM public.llm_profiles f {TIERS} {ACTIVE_RESOURCES}
         WHERE (tier.capability <> 'decision' OR $1)
           AND {HAS_CAPABILITY}"
    );
    query_scalar(&sql)
        .bind(include_decisions)
        .fetch_one(db)
        .await
}

/// Configured-resource discovery for the OpenAI-compatible API. This lists
/// model identities and context sizes, not provider configuration or health.
pub async fn configured_chat_models(db: &mut PgConnection) -> Result<Value, Error> {
    query_scalar(
        "SELECT jsonb_build_object('object','list','data',coalesce(jsonb_agg(
             jsonb_build_object('id',l.code,'object','model','created',0,
                 'owned_by',coalesce(p.name,'galaris'),'context_length',l.context_length)
             ORDER BY l.label,l.id), '[]'::jsonb))
         FROM public.llms AS l
         LEFT JOIN public.llm_providers AS p ON p.id=l.llm_provider_id AND p.deleted_at IS NULL
         WHERE l.deleted_at IS NULL AND l.service_capabilities @> '[\"chat\"]'::jsonb",
    ).fetch_one(db).await
}

pub async fn anthropic_catalog(db: &mut PgConnection) -> Result<Value, Error> {
    let sql = format!(
        "SELECT coalesce(jsonb_agg(jsonb_build_object('type','model',
         'id',f.code || '/' || tier.selector,'display_name',f.code || '/' || tier.selector,
         'created_at','1970-01-01T00:00:00Z') ORDER BY f.code, tier.ordinal),'[]'::jsonb)
         FROM public.llm_profiles f {TIERS} {ACTIVE_RESOURCES}
         WHERE tier.capability='chat' AND {HAS_CAPABILITY}"
    );
    let data: Value = query_scalar(&sql).fetch_one(db).await?;
    let first = &data[0]["id"];
    let last = data
        .as_array()
        .and_then(|items| items.last())
        .map_or(&Value::Null, |row| &row["id"]);
    Ok(json!({"data":data,"has_more":false,"first_id":first,"last_id":last}))
}

pub enum TextSelectorState {
    Invalid,
    Missing,
    Available,
}

pub async fn read_text_selector(
    db: &mut PgConnection,
    selector: &str,
) -> Result<TextSelectorState, Error> {
    let Some((profile, tier)) = text_selector(selector) else {
        return Ok(TextSelectorState::Invalid);
    };
    let sql = format!(
        "SELECT EXISTS(SELECT 1 FROM public.llm_profiles f {TIERS} {ACTIVE_RESOURCES}
        WHERE f.code=$1 AND tier.selector=$2 AND tier.capability='chat' AND {HAS_CAPABILITY})"
    );
    let present: bool = query_scalar(&sql)
        .bind(profile)
        .bind(tier)
        .fetch_one(db)
        .await?;
    Ok(if present {
        TextSelectorState::Available
    } else {
        TextSelectorState::Missing
    })
}

pub(crate) enum TextBinding {
    Invalid,
    Missing,
    Bound { model: i32, effort: Option<String> },
}

fn canonical_effort(value: Option<&str>) -> Option<String> {
    let normalized = value?.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "minimal" => Some("low".into()),
        "none" | "low" | "medium" | "high" | "xhigh" | "max" => Some(normalized),
        _ => None,
    }
}

pub(crate) async fn text_binding(
    tx: &mut Transaction<'_, Postgres>,
    selector: &str,
) -> Result<TextBinding, Error> {
    let Some((profile, tier)) = text_selector(selector) else {
        return Ok(TextBinding::Invalid);
    };
    let sql = format!(
        "SELECT tier.llm_id, tier.effort FROM public.llm_profiles f {TIERS}
        WHERE f.code=$1 AND tier.selector=$2 AND tier.capability='chat' FOR SHARE OF f"
    );
    let Some(row) = query(&sql)
        .bind(profile)
        .bind(tier)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(TextBinding::Missing);
    };
    let Some(model) = row.try_get::<Option<i32>, _>("llm_id")? else {
        return Ok(TextBinding::Missing);
    };
    Ok(TextBinding::Bound {
        model,
        effort: canonical_effort(row.try_get("effort")?),
    })
}

fn text_selector(selector: &str) -> Option<(&str, &str)> {
    let (profile, tier) = selector.split_once('/')?;
    matches!(
        tier,
        "text/ultra-low" | "text/low" | "text/standard" | "text/default" | "text/high"
    )
    .then_some((profile, tier))
}
