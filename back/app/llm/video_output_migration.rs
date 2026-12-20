//! Retire the former output modality without changing any video input selection.
use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError, ddl::Kind, ensure_schema,
    module_actions::{Contraction, ModuleAction, Phase, Requirement},
};

pub(super) const RETIRE: ModuleAction = ModuleAction {
    key: "app.llm.retire_video_generation",
    phase: Phase::AfterExpand,
    checksum: "retire-video-output-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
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

// Either column may already be absent on a resumed or partial upgrade.
const SETTINGS: &str = "
    SELECT 'llm_profiles' AS source, p.id AS row_key,
           to_jsonb(p)->'video_generation_llm_id' AS value
    FROM public.llm_profiles p WHERE to_jsonb(p)->>'video_generation_llm_id' IS NOT NULL
    UNION ALL
    SELECT 'llms', m.id, to_jsonb(m)->'output_video'
    FROM public.llms m WHERE to_jsonb(m)->>'output_video' = 'true'";

async fn retire(db: &mut PgConnection) -> Result<(), DbAdminError> {
    ensure_schema(db, "galaris_migration").await?;
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS galaris_migration.video_output_settings AS {SETTINGS}"
    ))
    .execute(&mut *db)
    .await?;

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
    let archived: bool = sqlx::query_scalar(
        "SELECT to_regclass('galaris_migration.video_output_settings') IS NOT NULL",
    )
    .fetch_one(&mut *db)
    .await?;
    if !archived {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(&format!(
        "SELECT NOT EXISTS (({SETTINGS}) EXCEPT TABLE galaris_migration.video_output_settings)
            AND NOT EXISTS (SELECT FROM public.llm_providers WHERE deleted_at IS NULL
                            AND (catalog_code='byteplus' OR provider_type='byteplus'))
            AND NOT EXISTS (SELECT FROM public.llms WHERE deleted_at IS NULL
                            AND (primary_capability='video_generation'
                                 OR service_capabilities ? 'video_generation'))"
    ))
    .fetch_one(db)
    .await?)
}

#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL database named dbadmin_video_test"]
async fn preserves_analysis_and_retires_output_on_upgrade() -> Result<(), Box<dyn std::error::Error>> {
    use crate::core::{database, dbadmin, settings::Settings};

    let settings = Settings::from_env()?;
    assert_eq!(settings.database.name, "dbadmin_video_test");
    let pool = database::pool(&settings.database);
    let sync = || Box::pin(dbadmin::synchronize(&pool, &settings, "test", false));
    let fresh = sync().await?;
    assert_eq!(fresh.verdict, "converged", "{:?}", fresh.issues);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT NOT EXISTS (SELECT FROM llms WHERE service_capabilities ? 'video_generation')
            AND EXISTS (SELECT FROM llm_profiles WHERE video_llm_id IS NOT NULL)",
    )
    .fetch_one(&pool)
    .await?);

    let description = || sqlx::query_scalar::<_, String>(
        "SELECT description FROM services WHERE code='multimedia'",
    ).fetch_one(&pool);
    let current = description().await?;
    sqlx::raw_sql(
        r#"UPDATE dbadmin_actions SET checksum='openrouter-reference-v1'
           WHERE key='app.llm.initial_configuration';
           UPDATE services SET description=replace(description,
               'generate sound effects and music.', 'generate sound, music and video.')
           WHERE code='multimedia';
           ALTER TABLE llms ADD COLUMN output_video boolean NOT NULL DEFAULT false;
           ALTER TABLE llm_profiles ADD COLUMN video_generation_llm_id integer REFERENCES llms(id);
           INSERT INTO llm_providers(name,catalog_code,provider_type,base_url)
           VALUES ('Historical provider','byteplus','byteplus','https://synthetic.invalid');
           INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,
                            service_capabilities,input_video,output_video,output_text)
           SELECT p.id,v.code,v.code,v.code,v.cap,v.caps::jsonb,v.mixed,true,v.mixed
           FROM (VALUES
              ('openrouter','synthetic-video','chat','["chat","video_generation"]',false),
              ('openrouter','synthetic-mixed','video_generation',
               '["video_generation","video_understanding","chat"]',true),
              ('byteplus','synthetic-former','video_generation','["video_generation"]',false)
           ) v(provider,code,cap,caps,mixed) JOIN llm_providers p ON p.catalog_code=v.provider;
           INSERT INTO llm_profiles(code,label,created_at,updated_at,video_llm_id,
                                    video_generation_llm_id,text_low_llm_id,text_standard_llm_id)
           SELECT 'synthetic-video','Historical profile',now(),now(),a.id,g.id,g.id,a.id
           FROM llms a, llms g WHERE a.code='synthetic-mixed' AND g.code='synthetic-video';"#,
    )
    .execute(&pool)
    .await?;
    assert_ne!(description().await?, current);
    for pass in 0..2 {
        let result = sync().await?;
        assert_eq!(result.verdict, "converged", "{:?}", result.issues);
        assert_eq!(result.schema_changed, pass == 0);
        if pass == 0 {
            assert_eq!(description().await?, current);
            sqlx::query("UPDATE services SET description='Operator notes' WHERE code='multimedia'")
                .execute(&pool)
                .await?;
        } else {
            assert_eq!(description().await?, "Operator notes");
        }
        assert!(sqlx::query_scalar::<_, bool>(
            r#"SELECT NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema='public'
                    AND (table_name,column_name) IN
                        (('llms','output_video'),('llm_profiles','video_generation_llm_id')))
               AND EXISTS (SELECT FROM llm_profiles p JOIN llms m ON m.id=p.video_llm_id
                   WHERE p.code='synthetic-video' AND m.code='synthetic-mixed'
                     AND p.text_low_llm_id IS NULL AND p.text_standard_llm_id=m.id
                     AND m.input_video AND m.output_text AND m.deleted_at IS NULL
                     AND m.primary_capability='video_understanding'
                     AND m.service_capabilities='["video_understanding","chat"]'::jsonb)
               AND (SELECT count(*) FROM llms WHERE code IN ('synthetic-video','synthetic-former')
                    AND deleted_at IS NOT NULL)=2
               AND EXISTS (SELECT FROM llm_providers WHERE catalog_code='byteplus'
                           AND deleted_at IS NOT NULL AND NOT is_active)
               AND EXISTS (SELECT FROM galaris_migration.video_output_settings a
                   JOIN llm_profiles p ON a.source='llm_profiles' AND p.id=a.row_key
                   JOIN llms g ON a.value=to_jsonb(g.id)
                   WHERE p.code='synthetic-video' AND g.code='synthetic-video')"#,
        )
        .fetch_one(&pool)
        .await?);
    }
    Ok(())
}
