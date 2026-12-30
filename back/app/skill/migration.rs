use sqlx::PgConnection;

use super::service;
use crate::{
    app::connection::runtime::MANAGEMENT_SCOPE,
    core::dbadmin::{
        DbAdminError,
        module_actions::{ModuleAction, Phase, Requirement},
    },
};

const LEGACY_SCOPE: &str = "tools.management_scope";

pub(super) const RENAME_TOOL: ModuleAction = ModuleAction {
    key: "app.skill.rename_tool",
    phase: Phase::AfterExpand,
    required: true,
    contractions: &[],
    requires_schema: &[
        Requirement {
            table: "services",
            column: Some("code"),
        },
        Requirement {
            table: "connections",
            column: Some("service_id"),
        },
        Requirement {
            table: "connection_params",
            column: Some("param_name"),
        },
        Requirement {
            table: "skills",
            column: Some("code"),
        },
    ],
    predicate: |_| true,
    apply: |db, _| Box::pin(rename(db)),
    postcondition: |db, _| Box::pin(complete(db)),
};

async fn reserved(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.skills WHERE deleted_at IS NULL
                          AND owner_agent_id IS NULL AND code='personnal')",
    )
    .fetch_one(db)
    .await
}

async fn complete(db: &mut PgConnection) -> Result<bool, DbAdminError> {
    if reserved(db).await? {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT 1 FROM public.services WHERE code='skill_management')",
    )
    .fetch_one(db)
    .await?)
}

async fn rename(db: &mut PgConnection) -> Result<(), DbAdminError> {
    service::lock_catalogue(db).await?;
    if reserved(db).await? {
        return Err(DbAdminError::Message(
            "Legacy generic skill 'personnal' must be explicitly renamed; its data was retained",
        ));
    }
    let legacy: Option<i32> =
        sqlx::query_scalar("SELECT id FROM public.services WHERE code='skill_management'")
            .fetch_optional(&mut *db)
            .await?;
    let Some(legacy) = legacy else {
        return Ok(());
    };
    sqlx::query("SELECT pg_advisory_xact_lock(147,$1)")
        .bind(legacy)
        .execute(&mut *db)
        .await?;
    // Retain every reference to the original Service, its accounts and tool
    // policies. Two different Services must never be merged automatically.
    let live: Vec<(i32, String)> = sqlx::query_as(
        "SELECT id,code FROM public.services
        WHERE code IN ('skills','skill_management') ORDER BY id FOR UPDATE",
    )
    .fetch_all(&mut *db)
    .await?;
    if !live
        .iter()
        .any(|(id, code)| *id == legacy && code == "skill_management")
    {
        return Ok(());
    }
    if live.iter().any(|(_, code)| code == "skills") {
        return Err(DbAdminError::Message(
            "Conflicting Skills Service identities; existing Services and connections retained",
        ));
    }
    // The historical skill_management service delegated active connections
    // globally when no explicit scope was ever set. Preserve an explicit
    // canonical scope or older alias, including null/disabled values.
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        SELECT c.id,$2,CASE WHEN old.id IS NOT NULL THEN old.param_value ELSE 'all' END
        FROM public.connections c
        LEFT JOIN public.connection_params old ON old.connection_id=c.id AND old.param_name=$3
        WHERE c.service_id=$1 AND c.active
        ON CONFLICT(connection_id,param_name) DO NOTHING",
    )
    .bind(legacy)
    .bind(MANAGEMENT_SCOPE)
    .bind(LEGACY_SCOPE)
    .execute(&mut *db)
    .await?;
    sqlx::query("UPDATE public.services SET code='skills' WHERE id=$1 AND code='skill_management'")
        .bind(legacy)
        .execute(&mut *db)
        .await?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/migration/mod.rs"]
mod tests;
