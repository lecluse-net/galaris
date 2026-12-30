use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgConnection, PgPool};
use std::sync::Arc;

use super::storage::{Inspection, Library};
use crate::core::store::Store;

const CATALOGUE_LOCK: i64 = 1741533121;
const GALARIS_AGENT_PARAMETER: &str = "galaris.agent_id";
const PLUGIN_DEVELOPMENT: &str = "galaris-plugin-development";
const GALARIS_SPECIALIST_SKILLS: &[&str] =
    &["galaris-lab", "galaris-knowledge", PLUGIN_DEVELOPMENT];
pub(super) const SYSTEM: &[(&str, &str, bool)] = &[
    ("galaris", "Galaris", true),
    ("galaris-lab", "Galaris Lab", false),
    ("galaris-knowledge", "Connaissance de Galaris", false),
    (
        PLUGIN_DEVELOPMENT,
        "Développement de plugins Galaris",
        false,
    ),
];
pub(super) const REGISTERED_DRIVERS: &[&str] = &["internal", "claude_embedded", "openai_messages"];

pub(super) async fn lock_catalogue(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(CATALOGUE_LOCK)
        .execute(db)
        .await?;
    Ok(())
}

pub(super) async fn read_catalogue(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared($1)")
        .bind(CATALOGUE_LOCK)
        .execute(db)
        .await?;
    Ok(())
}

/// Read the installation catalogue without treating private packages as shared ones.
pub(crate) async fn has_configured_skills(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.skills WHERE deleted_at IS NULL AND owner_agent_id IS NULL)",
    )
    .fetch_one(db)
    .await
}

#[derive(FromRow, Serialize)]
pub(super) struct Shared {
    pub id: i32,
    pub code: String,
    pub label: String,
    pub revision: i32,
    pub system: bool,
    pub enabled: bool,
    pub category_id: Option<i32>,
    pub category_label: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
pub(super) struct SharedSkill {
    #[serde(flatten)]
    pub row: Shared,
    #[serde(flatten)]
    pub inspection: Inspection,
}

impl Shared {
    pub(super) fn inspect(self, library: &Library) -> SharedSkill {
        let inspection = library.inspect(&self.code, None);
        SharedSkill {
            row: self,
            inspection,
        }
    }
}

pub(super) async fn shared(
    db: &mut PgConnection,
    id: Option<i32>,
) -> Result<Vec<Shared>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.id,s.code,s.label,s.revision,s.system,s.enabled,s.category_id,
                c.label AS category_label,s.created_at,s.updated_at
         FROM public.skills s
         LEFT JOIN public.skill_categories c ON c.id=s.category_id AND c.deleted_at IS NULL
         WHERE s.owner_agent_id IS NULL AND s.deleted_at IS NULL
         AND ($1::integer IS NULL OR s.id=$1)
         ORDER BY s.label,s.code",
    )
    .bind(id)
    .fetch_all(db)
    .await
}

#[derive(FromRow, Serialize)]
pub(super) struct Category {
    pub id: i32,
    pub label: String,
    pub skill_count: i64,
}

// Labels and counts are independent of the requesting agent. The catalogue
// contains no package content, per-agent assignments or visibility decisions.
static CATEGORIES: Store<(), Vec<Category>> = Store::new(
    &["skill_categories", "skills"],
    1,
    256 * 1024,
    |_, rows| {
        if rows.len() > 1024 {
            return usize::MAX;
        }
        let bytes = size_of::<Vec<Category>>()
            .saturating_add(rows.capacity().saturating_mul(size_of::<Category>()));
        rows.iter().fold(bytes, |sum, row| {
            sum.saturating_add(row.label.capacity()).saturating_add(32)
        })
    },
);

pub(super) async fn category_catalogue(pool: &PgPool) -> Result<Arc<Vec<Category>>, sqlx::Error> {
    CATEGORIES
        .get_or_try_init(pool, (), || async {
            let mut connection = pool.acquire().await?;
            categories(&mut connection, None).await
        })
        .await
}

pub(super) async fn categories(
    db: &mut PgConnection,
    id: Option<i32>,
) -> Result<Vec<Category>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.id,c.label,count(s.id) AS skill_count FROM public.skill_categories c
         LEFT JOIN public.skills s ON s.category_id=c.id AND s.deleted_at IS NULL
         WHERE c.deleted_at IS NULL AND ($1::integer IS NULL OR c.id=$1)
         GROUP BY c.id ORDER BY c.label",
    )
    .bind(id)
    .fetch_all(db)
    .await
}

/// Writers and matrix filters already hold a catalogue lock. Resolve the
/// live label without counting every package attached to the category.
pub(super) async fn category_label(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT label FROM public.skill_categories WHERE id=$1 AND deleted_at IS NULL")
        .bind(id)
        .fetch_optional(db)
        .await
}

pub(super) async fn existing_code(
    db: &mut PgConnection,
    code: &str,
) -> Result<Option<(i32, bool, bool)>, sqlx::Error> {
    sqlx::query_as("SELECT id,(deleted_at IS NULL),system FROM public.skills WHERE code=$1 AND owner_agent_id IS NULL FOR UPDATE")
        .bind(code).fetch_optional(db).await
}

/// The caller owns the catalogue lock. A rescan preserves the operator's
/// labels and policy for installed packages, even when restoring them.
async fn ensure_catalogued_skills(
    db: &mut PgConnection,
    installed: &[String],
) -> Result<(usize, usize), sqlx::Error> {
    let codes: Vec<_> = SYSTEM.iter().map(|&(code, _, _)| code).collect();
    let labels: Vec<_> = SYSTEM.iter().map(|&(_, label, _)| label).collect();
    let defaults: Vec<_> = SYSTEM.iter().map(|&(_, _, enabled)| enabled).collect();
    let (created, restored): (i64, i64) = sqlx::query_as(
        "WITH proposed AS (
            SELECT code,label,true AS system,enabled
            FROM unnest($1::text[], $2::text[], $3::boolean[]) p(code,label,enabled)
            UNION ALL
            SELECT code,code,false,false FROM unnest($4::text[]) user_package(code)
         ), existing AS MATERIALIZED (
            SELECT s.id,s.code,s.deleted_at FROM public.skills s
            JOIN proposed p ON p.code=s.code
            WHERE s.owner_agent_id IS NULL ORDER BY s.id FOR UPDATE OF s
         ), inserted AS (
            INSERT INTO public.skills(code,label,system,global_enabled)
            SELECT code,label,system,enabled FROM proposed p
            WHERE NOT EXISTS (SELECT FROM existing e WHERE e.code=p.code)
            RETURNING id
         ), updated AS (
            UPDATE public.skills s SET deleted_at=NULL,deleted_by=NULL,
                label=CASE WHEN p.system THEN p.label ELSE s.label END,
                system=p.system OR s.system
            FROM existing e JOIN proposed p ON p.code=e.code
            WHERE s.id=e.id AND (e.deleted_at IS NOT NULL
              OR (p.system AND (s.label IS DISTINCT FROM p.label OR NOT s.system)))
            RETURNING e.deleted_at IS NOT NULL AS restored
         )
         SELECT (SELECT count(*) FROM inserted), (SELECT count(*) FROM updated WHERE restored)",
    )
    .bind(codes)
    .bind(labels)
    .bind(defaults)
    .bind(installed)
    .fetch_one(db)
    .await?;
    Ok((created as usize, restored as usize))
}

pub(super) async fn create_shared(
    db: &mut PgConnection,
    code: &str,
    label: &str,
    category: Option<i32>,
    previous: Option<i32>,
    actor: i32,
) -> Result<i32, sqlx::Error> {
    let id = match previous {
        Some(id) => {
            sqlx::query("UPDATE public.skills SET label=$2,revision=revision+1,deleted_at=NULL,deleted_by=NULL,
                category_id=COALESCE($3,category_id),updated_at=now(),updated_by=$4 WHERE id=$1")
                .bind(id).bind(label).bind(category).bind(actor).execute(&mut *db).await?;
            id
        },
        None => sqlx::query_scalar("INSERT INTO public.skills (code,label,category_id,created_by) VALUES($1,$2,$3,$4) RETURNING id")
            .bind(code).bind(label).bind(category).bind(actor).fetch_one(&mut *db).await?,
    };
    ensure_shared_assignments(db, id).await?;
    Ok(id)
}

pub(super) async fn ensure_shared_assignments(
    db: &mut PgConnection,
    id: i32,
) -> Result<(), sqlx::Error> {
    ensure_assignments(db, None, Some(id), false).await
}

/// Called by Agent creation after admission and insertion of its new identity,
/// on the same transaction. For an existing identity, callers must hold the
/// catalogue lock before locking the agent row, via `lock_agent_assignment_catalogue`.
/// Taking the same lock here again is safe on the same transaction. This
/// initializer adds no authorization override and leaves commit and rollback
/// to the caller.
pub(crate) async fn initialize_agent_assignments(
    db: &mut PgConnection,
    agent: i32,
) -> Result<(), sqlx::Error> {
    lock_catalogue(db).await?;
    ensure_assignments(db, Some(agent), None, false).await
}

/// In the authorized Agent update transaction, acquire this before any lock
/// on an existing agent row. Skills ownership and policy writers take the
/// same locks in catalogue-then-agent order.
pub(crate) async fn lock_agent_assignment_catalogue(
    db: &mut PgConnection,
) -> Result<(), sqlx::Error> {
    lock_catalogue(db).await
}

/// Called during authorized Agent archival, after the same transaction takes
/// the catalogue lock and then locks the agent row. Package ownership and
/// assignment history remain intact. Restoration never reactivates them.
pub(crate) async fn deactivate_owned_assignments(
    db: &mut PgConnection,
    agent: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.agent_skills a SET active=false FROM public.skills s
         WHERE s.id=a.skill_id AND s.owner_agent_id=$1 AND a.active IS DISTINCT FROM false",
    )
    .bind(agent)
    .execute(db)
    .await?;
    Ok(())
}

/// Initial grants for the newly inserted installation assistant. Its canonical
/// parameter must already have been written in this transaction. Never call
/// after bootstrap to repair a missing assignment: regular catalogue seeding
/// preserves later administrative settings.
pub(crate) async fn initialize_galaris_agent_skills(
    db: &mut PgConnection,
    agent: i32,
) -> Result<(), sqlx::Error> {
    lock_catalogue(db).await?;
    let canonical: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.params p
         JOIN public.agents a ON p.value=a.id::text
         WHERE p.name=$2 AND a.id=$1 AND a.deleted_at IS NULL AND a.agent_driver=ANY($3))",
    )
    .bind(agent)
    .bind(GALARIS_AGENT_PARAMETER)
    .bind(REGISTERED_DRIVERS)
    .fetch_one(&mut *db)
    .await?;
    if !canonical {
        return Err(sqlx::Error::RowNotFound);
    }

    // Agent may initialize during a fresh install before the Skills dataset.
    // Only the bundled catalogue is needed here, not a rescan of user data.
    ensure_catalogued_skills(db, &[]).await?;
    ensure_assignments(db, Some(agent), None, false).await?;
    sqlx::query(
        "UPDATE public.agent_skills a SET active=true FROM public.skills s
         WHERE a.agent_id=$1 AND a.skill_id=s.id AND s.owner_agent_id IS NULL
           AND s.deleted_at IS NULL AND s.code=ANY($2) AND a.active IS DISTINCT FROM true",
    )
    .bind(agent)
    .bind(GALARIS_SPECIALIST_SKILLS)
    .execute(db)
    .await?;
    Ok(())
}

/// The catalogue lock excludes other seeders and category edits. Only the
/// full installation scan assigns the default category to bundled guides.
pub(super) async fn seed_catalogue(
    db: &mut PgConnection,
    installed: &[String],
) -> Result<(usize, usize), sqlx::Error> {
    let counts = ensure_catalogued_skills(db, installed).await?;
    let codes: Vec<_> = SYSTEM.iter().map(|&(code, _, _)| code).collect();
    sqlx::query(
        "WITH existing AS (
            SELECT id FROM public.skill_categories WHERE label='Galaris'
         ), inserted AS (
            INSERT INTO public.skill_categories(label)
            SELECT 'Galaris' WHERE NOT EXISTS (SELECT FROM existing) RETURNING id
         ), restored AS (
            UPDATE public.skill_categories SET deleted_at=NULL,deleted_by=NULL
            WHERE id=(SELECT id FROM existing) AND deleted_at IS NOT NULL
         )
         UPDATE public.skills SET category_id=(
            SELECT id FROM existing UNION ALL SELECT id FROM inserted
         ) WHERE owner_agent_id IS NULL AND deleted_at IS NULL
            AND code=ANY($1) AND category_id IS NULL",
    )
    .bind(codes)
    .execute(&mut *db)
    .await?;
    seed_assignments(db).await?;
    Ok(counts)
}

async fn seed_assignments(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    ensure_assignments(db, None, None, true).await
}

async fn ensure_assignments(
    db: &mut PgConnection,
    agent: Option<i32>,
    skill: Option<i32>,
    installation_defaults: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.agent_skills(agent_id,skill_id,active)
                 SELECT a.id,s.id,CASE WHEN $4 AND s.code=$5 AND EXISTS(
                    SELECT 1 FROM public.params p WHERE p.name=$6 AND p.value=a.id::text
                 ) THEN true ELSE NULL END
                 FROM public.agents a CROSS JOIN public.skills s
                 WHERE a.deleted_at IS NULL AND a.agent_driver=ANY($1)
                    AND s.owner_agent_id IS NULL AND s.deleted_at IS NULL
                    AND ($2::integer IS NULL OR a.id=$2)
                    AND ($3::integer IS NULL OR s.id=$3)
                    AND NOT EXISTS (SELECT FROM public.agent_skills sa
                                    WHERE sa.agent_id=a.id AND sa.skill_id=s.id)
                 ON CONFLICT(agent_id,skill_id) DO NOTHING",
    )
    .bind(REGISTERED_DRIVERS)
    .bind(agent)
    .bind(skill)
    .bind(installation_defaults)
    .bind(PLUGIN_DEVELOPMENT)
    .bind(GALARIS_AGENT_PARAMETER)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn update_shared(
    db: &mut PgConnection,
    id: i32,
    label: Option<&str>,
    actor: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.skills SET label=COALESCE($2,label),revision=revision+1,updated_at=now(),updated_by=$3 WHERE id=$1")
        .bind(id).bind(label).bind(actor).execute(db).await?;
    Ok(())
}

pub(super) async fn delete_shared(
    db: &mut PgConnection,
    id: i32,
    actor: i32,
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query("DELETE FROM public.agent_skills WHERE skill_id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE public.skills SET deleted_at=now(),deleted_by=$2 WHERE id=$1")
        .bind(id)
        .bind(actor)
        .execute(&mut *db)
        .await?;
    Ok(Vec::new())
}

/// Scoped agents only. The persisted matrix also stores inherited (NULL) decisions.
#[derive(Serialize)]
pub(super) struct SkillAgent {
    pub id: i32,
    pub code: String,
    pub label: String,
    pub driver: String,
}

pub(super) async fn agents(
    db: &mut PgConnection,
    user: i32,
    global: bool,
) -> Result<Vec<SkillAgent>, sqlx::Error> {
    let agents = crate::app::agent::managed_driver_options(db, user, global, REGISTERED_DRIVERS)
        .await?;
    Ok(agents.into_iter().map(|(id, code, label, driver)| {
        SkillAgent { id, code, label, driver }
    }).collect())
}

pub(super) async fn enable_shared(
    db: &mut PgConnection,
    id: i32,
    enabled: bool,
    actor: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.skills SET enabled=$2,revision=revision+1,updated_at=now(),updated_by=$3 WHERE id=$1")
        .bind(id).bind(enabled).bind(actor).execute(db).await?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/service/mod.rs"]
mod tests;
