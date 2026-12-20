//! Public names for pickers, separate from account state and configuration.
use crate::core::store::Store;
use serde::Serialize;
use sqlx::{Error, PgConnection, PgExecutor, PgPool};

#[derive(Clone, Serialize, sqlx::FromRow)]
pub(crate) struct ServiceReference {
    pub(crate) id: i32,
    pub(crate) code: String,
    pub(crate) label: String,
}

// Only product-defined families (e.g. Process engines) can be keys. The SQL
// order is part of the presentation, including the database's collation.
type Family = &'static [&'static str];
static REFERENCES: Store<Family, Vec<ServiceReference>> =
    Store::new(&["services"], 8, 64 * 1024, |codes, rows| {
        if rows.is_empty() || codes.len() > 64 {
            return usize::MAX;
        }
        let size = size_of::<Family>()
            .saturating_add(size_of::<Vec<ServiceReference>>())
            .saturating_add(
                rows.capacity()
                    .saturating_mul(size_of::<ServiceReference>()),
            );
        rows.iter().fold(size, |bytes, row| {
            bytes
                .saturating_add(row.code.capacity())
                .saturating_add(row.label.capacity())
        })
    });

pub(crate) async fn references(
    pool: &PgPool,
    codes: Family,
) -> Result<Vec<ServiceReference>, Error> {
    let rows = REFERENCES
        .get_or_try_init(pool, codes, || references_in(pool, codes))
        .await?;
    Ok((*rows).clone())
}

/// Keep the catalogue in the same snapshot as the caller's authority checks.
pub(crate) async fn references_in<'e>(
    db: impl PgExecutor<'e>,
    codes: &[&str],
) -> Result<Vec<ServiceReference>, Error> {
    sqlx::query_as("SELECT id,code,label FROM public.services WHERE code=ANY($1) ORDER BY label,id")
        .bind(codes)
        .fetch_all(db)
        .await
}

pub(crate) async fn lock_by_code(db: &mut PgConnection, code: &str) -> Result<Option<i32>, Error> {
    sqlx::query_scalar("SELECT id FROM public.services WHERE code=$1 FOR SHARE")
        .bind(code)
        .fetch_optional(db)
        .await
}

pub(crate) async fn lock_code(db: &mut PgConnection, id: i32) -> Result<Option<String>, Error> {
    sqlx::query_scalar("SELECT code FROM public.services WHERE id=$1 FOR SHARE")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Seal an exact Service generation for a Process proposal without
/// transferring its protocol credentials to the caller.
pub(crate) async fn lock_stamp(
    db: &mut PgConnection,
    code: &str,
) -> Result<Option<(i32, String)>, Error> {
    sqlx::query_as(
        "SELECT id,encode(sha256(convert_to(to_jsonb(s)::text,'UTF8')),'hex')
         FROM public.services s WHERE s.code=$1 FOR SHARE",
    )
    .bind(code)
    .fetch_optional(db)
    .await
}

/// Keep the built-in agent selection and REST target pinned for the
/// lifetime of the Work admission transaction.
pub(crate) async fn lock_skill_target(
    db: &mut PgConnection,
    service: i32,
    agent: i32,
) -> Result<Option<String>, Error> {
    sqlx::query_scalar(
        "SELECT s.code FROM public.services s JOIN public.params p ON p.name='galaris.agent_id'
         JOIN public.agents a ON p.value=a.id::text AND a.id=$2 AND a.deleted_at IS NULL
         WHERE s.id=$1 AND jsonb_typeof(s.rest_config)='object' AND s.rest_config<>'{}'::jsonb
           AND a.agent_driver IN ('internal','claude_embedded') FOR SHARE OF s,p,a",
    )
    .bind(service)
    .bind(agent)
    .fetch_optional(db)
    .await
}

/// Validate the providers of a batch of resource locators in the caller's
/// transaction. Individual source permissions remain with their domains.
pub(crate) async fn resource_providers(
    db: &mut PgConnection,
    codes: &[&str],
) -> Result<std::collections::BTreeSet<String>, Error> {
    if codes.is_empty() {
        return Ok(Default::default());
    }
    let rows = sqlx::query_scalar(
        "SELECT code FROM public.services WHERE code=ANY($1)
           AND (file_share_config->>'service' IS NOT NULL
             OR messenger_config->>'service' IS NOT NULL
             OR jsonb_typeof(mail_config)='object' OR code='mail')",
    )
    .bind(codes)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// A Skill-generation request binds the live source to its Work transaction.
/// The request still sanitizes URLs before constructing the objective.
#[derive(sqlx::FromRow)]
pub(crate) struct SkillSource {
    pub(crate) id: i32,
    pub(crate) code: String,
    pub(crate) label: String,
    pub(crate) rest: bool,
    pub(crate) base_url: Option<String>,
    pub(crate) documentation: Option<String>,
}

pub(crate) async fn lock_skill_source(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<SkillSource>, Error> {
    sqlx::query_as(
        "SELECT id,code,label,
                COALESCE(jsonb_typeof(rest_config)='object' AND rest_config<>'{}'::jsonb,false) AS rest,
                CASE WHEN jsonb_typeof(rest_config->'base_url')='string' THEN rest_config->>'base_url' END AS base_url,
                CASE WHEN jsonb_typeof(catalog->'documentation')='string' THEN catalog->>'documentation' END AS documentation
         FROM public.services WHERE id=$1 FOR SHARE",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}
