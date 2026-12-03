//! Read the canonical remembered permission journal on one authorized snapshot.

use galaris_database::{Error, PgConnection, query_scalar};
use serde_json::Value;

pub const ACCESS: &[&str] = &[
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
];

pub struct Filters {
    pub agent_id: Option<i64>,
    pub allowed: Option<bool>,
    pub pending: Option<bool>,
    pub search: String,
    pub offset: i64,
    pub limit: i64,
}

/// A global view includes old decisions on retired Agents, but they no
/// longer have an active approver. A scoped view uses the live managed IDs.
pub async fn list(
    db: &mut PgConnection,
    user: i32,
    managed: Option<&[i32]>,
    filters: Filters,
) -> Result<Value, Error> {
    let search = filters
        .search
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}'))
        .to_lowercase();
    query_scalar(PAGE)
        .bind(managed)
        .bind(filters.agent_id)
        .bind(search)
        .bind(filters.pending)
        .bind(filters.allowed)
        .bind(filters.offset)
        .bind(filters.limit)
        .bind(user)
        .fetch_one(db)
        .await
}

// Badge counts reflect the same owner/search filter but not the selected
// status tab. Load the live approver and conversation body only for the page.
const PAGE: &str = r#"
WITH base AS MATERIALIZED (
    SELECT p.id,p.created_at,p.allowed FROM public.permission_decisions p
    WHERE p.deleted_at IS NULL AND ($1::integer[] IS NULL OR p.agent_id=ANY($1))
      AND ($2::bigint IS NULL OR p.agent_id=$2)
      AND ($3::text='' OR strpos(lower(p.question),$3)>0 OR strpos(lower(p.permission_key),$3)>0)
), filtered AS MATERIALIZED (
    SELECT id,created_at FROM base
    WHERE ($4::boolean IS NULL OR $4=(allowed IS NULL))
      AND ($5::boolean IS NULL OR allowed IS NOT DISTINCT FROM $5)
), page AS (
    SELECT id FROM filtered ORDER BY created_at DESC,id OFFSET $6::bigint LIMIT $7::bigint
), visible AS (
    SELECT p.id,p.agent_id,p.permission_key,coalesce(i.body,p.question) AS question,
        p.allowed,p.approver_user_id,
        coalesce(nullif(coalesce(u.display_name,u.email),''),p.approver_user_id::text) AS approver_label,
        p.created_at,p.answered_at,
        coalesce(a.user_id=p.approver_user_id,false) AS active,
        coalesce(a.user_id=p.approver_user_id AND a.user_id=$8 AND p.allowed IS NOT NULL,false) AS can_decide,
        coalesce(a.user_id=p.approver_user_id AND a.user_id=$8 AND i.status='PENDING'
                 AND (i.expires_at IS NULL OR i.expires_at>statement_timestamp()),false) AS can_answer,
        i.options
    FROM page JOIN public.permission_decisions p USING(id)
    LEFT JOIN public.users u ON u.id=p.approver_user_id
    LEFT JOIN public.agents a ON a.id=p.agent_id AND a.deleted_at IS NULL
    LEFT JOIN public.messenger_interactions i ON p.allowed IS NULL AND i.id=p.interaction_id
)
SELECT jsonb_build_object(
    'total',(SELECT count(*) FROM filtered),
    'counts',(SELECT jsonb_build_object('allowed',count(*) FILTER (WHERE allowed),
        'denied',count(*) FILTER (WHERE NOT allowed),'pending',count(*) FILTER (WHERE allowed IS NULL)) FROM base),
    'items',coalesce((SELECT jsonb_agg(
        to_jsonb(v) || jsonb_build_object(
            'created_at',to_char(v.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS') ||
                CASE WHEN date_trunc('second',v.created_at)=v.created_at THEN '' ELSE to_char(v.created_at AT TIME ZONE 'UTC','.US') END || 'Z',
            'answered_at',to_char(v.answered_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS') ||
                CASE WHEN date_trunc('second',v.answered_at)=v.answered_at THEN '' ELSE to_char(v.answered_at AT TIME ZONE 'UTC','.US') END || 'Z',
            'options',CASE WHEN v.can_answer THEN coalesce((
                SELECT jsonb_agg(jsonb_build_object('id',option->>'id','label',option->>'label') ORDER BY position)
                FROM jsonb_array_elements(v.options) WITH ORDINALITY AS item(option,position)
            ),'[]'::jsonb) ELSE '[]'::jsonb END)
        ORDER BY v.created_at DESC,v.id) FROM visible v),'[]'::jsonb))
"#;
