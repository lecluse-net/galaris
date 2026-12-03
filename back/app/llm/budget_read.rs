//! Authenticated account and managed-account budget projections.

use galaris_database::{Error, PgConnection, query_scalar};
use serde_json::Value;

pub const ADMIN: &str = "LLM_BUDGET_ADMIN";
pub const EDIT_OWN: &str = "LLM_BUDGET_EDIT_OWN";

/// Read from the same authorized snapshot as the web credential and role.
/// A report never starts a session, creates a budget or holds an admission lock.
pub async fn own(db: &mut PgConnection, user: i32, can_configure: bool) -> Result<Value, Error> {
    let instant = observation(db).await?;
    query_scalar(OWN)
        .bind(user)
        .bind(instant)
        .bind(can_configure)
        .fetch_one(db)
        .await
}

/// Administrators may list every active account, or select only those they manage.
/// Team managers can read and configure their active members, not every user.
/// Credit request payloads are exclusive to the member and their managers.
pub async fn managed(
    db: &mut PgConnection,
    user: i32,
    admin: bool,
    managed_only: bool,
    offset: i64,
    limit: i64,
) -> Result<Value, Error> {
    let instant = observation(db).await?;
    query_scalar(MANAGED)
        .bind(user)
        .bind(instant)
        .bind(admin)
        .bind(managed_only)
        .bind(offset)
        .bind(limit)
        .fetch_one(db)
        .await
}

async fn observation(db: &mut PgConnection) -> Result<String, Error> {
    query_scalar("SELECT to_jsonb(clock_timestamp()) #>> '{}'")
        .fetch_one(db)
        .await
}

const OWN: &str = concat!(
    "WITH selected AS (
        SELECT u.id AS user_id, coalesce(nullif(u.display_name, ''), u.email) AS label,
               true AS include_requests
        FROM public.users u WHERE u.id = $1 AND u.is_active
    )",
    include_str!("budget_envelopes.sql"),
    "
    SELECT jsonb_build_object(
        'account', a.account,
        'can_configure_own', $3::boolean,
        'can_request_credit', EXISTS (
            SELECT 1 FROM public.team_users m
            JOIN public.agent_groups t ON t.id = m.team_id AND t.deleted_at IS NULL
            JOIN public.users manager ON manager.id = t.manager_user_id AND manager.is_active
            WHERE m.user_id = a.user_id AND manager.id <> a.user_id
        )
    ) FROM account_json a"
);

const MANAGED: &str = concat!(
    "WITH managed_members AS (
        SELECT DISTINCT m.user_id FROM public.team_users m
        JOIN public.agent_groups t ON t.id = m.team_id AND t.deleted_at IS NULL
        JOIN public.users manager ON manager.id = t.manager_user_id AND manager.is_active
        WHERE manager.id = $1 AND m.user_id <> manager.id
    ), visible_accounts AS MATERIALIZED (
        SELECT u.id AS user_id, coalesce(nullif(u.display_name, ''), u.email) AS label,
               m.user_id IS NOT NULL AS include_requests
        FROM public.users u LEFT JOIN managed_members m ON m.user_id = u.id
        WHERE u.is_active AND u.id <> $1 AND ($3::boolean AND NOT $4::boolean OR m.user_id IS NOT NULL)
    ), selected AS MATERIALIZED (
        SELECT * FROM visible_accounts ORDER BY user_id OFFSET $5::bigint LIMIT $6::bigint
    )",
    include_str!("budget_envelopes.sql"),
    "
    SELECT jsonb_build_object(
        'total', (SELECT count(*) FROM visible_accounts),
        'items', coalesce(jsonb_agg(a.account || jsonb_build_object(
            'can_configure', $3::boolean OR a.include_requests,
            'can_manage_credits', a.include_requests
        ) ORDER BY a.user_id), '[]'::jsonb)
    ) FROM account_json a"
);
