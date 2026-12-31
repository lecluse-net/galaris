//! Live Process sharing rules for ordinary and scheduled run reads.

use crate::core::authorize::ActorGrants as _;
use axum::http::{HeaderMap, StatusCode};
use sqlx::{PgConnection, Postgres, Transaction};
use std::collections::BTreeSet;
use serde_json::Value;
use uuid::Uuid;

use crate::core::{authorize, http::ApiError, user::Actor};

/// One transaction-local read for both the route privilege and the resource
/// scope. Never share these grants between requests, roles or snapshots.
pub(super) struct Grants(BTreeSet<String>);

impl Grants {
    const CODES: &[&str] = &[
        "PROCESS_READ", "PROCESS_EDIT", "PROCESS_LAUNCH", "PROCESS_ADMIN", "AGENT_MANAGE_ALL",
    ];

    pub(super) async fn read(db: &mut PgConnection, actor: &Actor) -> Result<Self, sqlx::Error> {
        authorize::granted_codes_in(db, actor, Self::CODES).await.map(Self)
    }

    /// Pin the authenticated caller and the management scope in a single
    /// grant lookup. Control actions still lock the run before reading ACLs.
    pub(super) async fn pin(
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        headers: &HeaderMap,
        required: &[&str],
    ) -> Result<Self, ApiError> {
        actor.lock_grants(tx, headers, required, &["AGENT_MANAGE_ALL", "PROCESS_ADMIN"])
            .await
            .map(Self)
    }

    pub(super) async fn lock_execution(
        tx: &mut Transaction<'_, Postgres>,
        user: i32,
        role: Option<i32>,
    ) -> Result<Self, sqlx::Error> {
        authorize::lock_granted_codes_in(
            tx, user, role, &["PROCESS_LAUNCH", "PROCESS_ADMIN", "AGENT_MANAGE_ALL"],
        )
        .await
        .map(Self)
    }

    pub(super) async fn require(
        db: &mut PgConnection,
        actor: &Actor,
        headers: &HeaderMap,
        required: &[&str],
    ) -> Result<Self, ApiError> {
        let grants = Self::read(db, actor).await?;
        if !grants.any(required) {
            return Err(authorize::missing_privileges(headers, required));
        }
        Ok(grants)
    }

    pub(super) fn any(&self, required: &[&str]) -> bool {
        required.iter().any(|code| self.0.contains(*code))
    }

    pub(super) fn management(&self) -> (bool, bool) {
        (self.0.contains("AGENT_MANAGE_ALL"), self.0.contains("PROCESS_ADMIN"))
    }

    /// An acting agent always replaces the human's own sharing grants.
    pub(super) async fn acting_as(
        &self,
        db: &mut PgConnection,
        actor: &Actor,
        agent: Option<i32>,
    ) -> Result<(bool, bool), ApiError> {
        let (global, admin) = self.management();
        if let Some(id) = agent
            && !crate::app::agent::managed(db, id, actor.user.id, global).await?
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Agent not found in the current management scope.",
            ));
        }
        Ok((global, agent.is_none() && admin))
    }
}

pub(super) async fn lock_management(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    role: Option<i32>,
) -> Result<(bool, bool), sqlx::Error> {
    let codes = authorize::lock_granted_codes_in(
        tx, user, role, &["AGENT_MANAGE_ALL", "PROCESS_ADMIN"],
    ).await?;
    Ok(Grants(codes).management())
}

pub(super) enum Access {
    Graph,
    Provenance,
    Read,
    Control,
    LaunchAsAgent,
}

pub(super) struct AuthorizedRun {
    pub(super) graph: Value,
    pub(super) managed_launcher: Option<i32>,
    pub(super) global: bool,
    pub(super) admin: bool,
}

/// Recheck access in the request transaction. Only callers that inspect the
/// frozen graph need the potentially large launch snapshot.
pub(super) async fn require_run(
    db: &mut PgConnection,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    agent: Option<i32>,
    access: Access,
) -> Result<AuthorizedRun, ApiError> {
    Grants::read(db, actor).await?
        .require_run(db, actor, headers, id, agent, access)
        .await
}

impl Grants {
    pub(super) async fn require_run(
        &self,
        db: &mut PgConnection,
        actor: &Actor,
        headers: &HeaderMap,
        id: Uuid,
        agent: Option<i32>,
        access: Access,
    ) -> Result<AuthorizedRun, ApiError> {
        const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];
        const CONTROL: &[&str] = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];
        let launcher = if matches!(access, Access::Provenance) {
            "CASE WHEN $3 OR r.launcher_agent_id IN (SELECT id FROM principals)
                  THEN r.launcher_agent_id END"
        } else {
            "NULL::integer"
        };
        let (privileges, acl, projection) = match access {
            Access::Graph | Access::Provenance => (
                READ,
                NATIVE_ACL,
                "coalesce(r.launch_snapshot#>'{definition,graph}','{}'::jsonb)",
            ),
            Access::Read => (READ, NATIVE_ACL, "'true'::jsonb"),
            Access::Control => (CONTROL, NATIVE_WRITE_ACL, "'true'::jsonb"),
            Access::LaunchAsAgent => (CONTROL, NATIVE_ACL, "'true'::jsonb"),
        };
        if !self.any(privileges) {
            return Err(authorize::missing_privileges(headers, privileges));
        }
        let (global, admin) = self.acting_as(db, actor, agent).await?;
        sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
        let delegated = crate::app::services::process_administration_sql().replace("$1", "$4");
        let (graph, managed_launcher): (Option<Value>, Option<i32>) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{PRINCIPALS}
             SELECT CASE WHEN (d.deleted_at IS NULL AND d.code IS NOT NULL AND {acl})
                          OR ($4 IS NOT NULL AND permission.unambiguous AND permission.delegated)
                    THEN {projection} END, {launcher}
             FROM public.process_runs r
             LEFT JOIN public.process_definitions d ON d.id=r.process_id
             {SHARE_CONFIG}
             CROSS JOIN LATERAL ({delegated}) permission
             WHERE r.id=$1 AND r.deleted_at IS NULL AND r.engine_code='galaris'"
        )))
        .bind(id)
        .bind(actor.user.id)
        .bind(global)
        .bind(agent)
        .bind(admin)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Internal run not found"))?;
        let graph = graph.ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Run access denied"))?;
        Ok(AuthorizedRun { graph, managed_launcher, global, admin })
    }
}

// $2 is the human viewer, $3 is global Agent management, $4 is an optional
// already authorized acting Agent, and $5 is the viewer's PROCESS_ADMIN grant.
pub(super) const PRINCIPALS: &str = "WITH principals AS (
            SELECT id FROM public.agents WHERE deleted_at IS NULL AND
                (($4::integer IS NOT NULL AND id=$4) OR ($4 IS NULL AND (user_id=$2 OR $3)))
         )";

pub(super) const SHARE_CONFIG: &str =
    "LEFT JOIN public.share_configs c ON c.id=d.share_id AND c.deleted_at IS NULL AND c.resource_kind='process'";

macro_rules! native_acl {
    ($write:literal, $lock:literal) => {
        concat!("(($4 IS NULL AND $5) OR EXISTS (
            SELECT FROM public.share_effective_access e WHERE e.share_id=c.id", $write, "
              AND (e.agent_id IN (SELECT id FROM principals)
                   OR ($4 IS NULL AND e.user_id=$2))", $lock, "
        ))")
    };
}

pub(super) const NATIVE_ACL: &str = native_acl!("", "");
pub(super) const NATIVE_WRITE_ACL: &str = native_acl!(" AND e.can_write", "");

pub(super) const LOCKED_NATIVE_WRITE_ACL: &str = native_acl!(" AND e.can_write", " FOR SHARE OF e");
pub(super) const LOCKED_NATIVE_ACL: &str = native_acl!("", " FOR SHARE OF e");

/// Apply only after authorizing the exact run. Administrative and delegated
/// reads depend on the current session, not a persistent file grant.
pub(super) fn file_scope() -> String {
    let delegation = crate::app::services::process_administration_sql().replace("$1", "$4");
    format!("{PRINCIPALS}, readable_files AS (
        SELECT l.id FROM public.process_run_files l JOIN public.process_runs r ON r.id=l.run_id
        CROSS JOIN LATERAL ({delegation}) permission
        WHERE l.run_id=$1 AND l.deleted_at IS NULL AND r.deleted_at IS NULL AND (
            l.file_id IS NULL OR l.uri IS DISTINCT FROM 'galaris://processes/runs/'||r.id||'/attachments/'||l.file_id
            OR ($4 IS NULL AND $5)
            OR ($4 IS NOT NULL AND permission.unambiguous AND permission.delegated)
            OR EXISTS (SELECT FROM public.file_context_access rights
                WHERE rights.file_id=l.file_id AND rights.in_process
                  AND (rights.agent_id IN (SELECT id FROM principals)
                       OR ($4 IS NULL AND rights.user_id=$2))))
    )")
}

/// Shared human run scope. Projections may add their own joins and never
/// broaden the launcher or live definition policy.
pub(super) fn visible_run_query(columns: &'static str, extra_joins: &'static str) -> String {
    visible_run_projection(columns, extra_joins, "r.id = $1")
}

pub(super) fn visible_run_projection(columns: &'static str, extra_joins: &'static str, selection: &'static str) -> String {
    format!(
        "{PRINCIPALS}
         SELECT {columns}
         FROM public.process_runs r
         LEFT JOIN public.process_definitions d ON d.id = r.process_id
         {SHARE_CONFIG}
         {extra_joins}
         WHERE ({selection}) AND r.deleted_at IS NULL
           AND CASE WHEN r.engine_code <> 'galaris' THEN
                $3 OR r.launcher_agent_id IN (SELECT id FROM principals)
           ELSE d.deleted_at IS NULL AND d.code IS NOT NULL AND {NATIVE_ACL} END",
    )
}
