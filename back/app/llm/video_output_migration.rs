//! Retire the former output modality without changing any video input selection.
use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError, ddl::Kind,
    module_actions::{Contraction, ModuleAction, Phase, Requirement},
};

pub(super) const RETIRE: ModuleAction = ModuleAction {
    key: "app.llm.retire_video_generation",
    phase: Phase::AfterExpand,
    required: true,
    contractions: &[
        Contraction::Column { table: "llms", column: "output_video" },
        Contraction::Column { table: "llm_profiles", column: "video_generation_llm_id" },
        Contraction::Object {
            table: "llm_profiles",
            kind: Kind::RefConstraint,
            name: "llm_profiles_video_generation_llm_id_fkey",
        },
    ],
    requires_schema: &[
        Requirement { table: "llms", column: Some("service_capabilities") },
        Requirement { table: "llm_profiles", column: Some("id") },
        Requirement { table: "llm_providers", column: Some("catalog_code") },
        Requirement { table: "user_llm_preferences", column: Some("voice_llm_id") },
        Requirement { table: "agents", column: Some("voice") },
    ],
    predicate: |delta| {
        delta.column_removed("llms", "output_video")
            || delta.column_removed("llm_profiles", "video_generation_llm_id")
    },
    apply: |db, _| Box::pin(retire(db)),
    postcondition: |db, _| Box::pin(complete(db)),
};

async fn retire(db: &mut PgConnection) -> Result<(), DbAdminError> {
    // Keep provider and model identities for call history. The former seeded
    // model advertised chat even though video was its only possible output.
    sqlx::query(
        "UPDATE public.llm_providers SET deleted_at=now(), is_active=false
         WHERE deleted_at IS NULL AND (catalog_code='byteplus' OR provider_type='byteplus')",
    )
    .execute(&mut *db)
    .await?;
    let retired = sqlx::query_scalar(
        "SELECT m.id FROM public.llms m
         WHERE m.deleted_at IS NULL AND (
             EXISTS (SELECT FROM public.llm_providers p WHERE p.id=m.llm_provider_id
                     AND (p.catalog_code='byteplus' OR p.provider_type='byteplus'))
             OR ((to_jsonb(m)->>'output_video' = 'true' OR service_capabilities ? 'video_generation')
                 AND NOT (output_text OR output_image OR output_file OR output_audio)
                 AND service_capabilities <@ '[\"chat\",\"video_generation\"]'::jsonb)
             OR (primary_capability='video_generation'
                 AND service_capabilities - 'video_generation' = '[]'::jsonb))
         ORDER BY m.id FOR UPDATE",
    )
    .fetch_all(&mut *db)
    .await?;
    super::configured_models::soft_delete(db, None, &retired).await?;
    sqlx::query(
        "UPDATE public.llms SET service_capabilities=service_capabilities - 'video_generation',
             primary_capability=CASE WHEN primary_capability='video_generation'
                 THEN (service_capabilities - 'video_generation')->>0 ELSE primary_capability END
         WHERE deleted_at IS NULL AND (primary_capability='video_generation'
             OR service_capabilities ? 'video_generation')",
    )
    .execute(db)
    .await?;
    Ok(())
}

async fn complete(db: &mut PgConnection) -> Result<bool, DbAdminError> {
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT FROM public.llm_providers WHERE deleted_at IS NULL
                            AND (catalog_code='byteplus' OR provider_type='byteplus'))
            AND NOT EXISTS (SELECT FROM public.llms WHERE deleted_at IS NULL
                            AND (primary_capability='video_generation'
                                 OR service_capabilities ? 'video_generation'))"
    )
    .fetch_one(db)
    .await?)
}

#[cfg(test)]
include!("tests/video_output_migration/cases.rs");
