#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL database named dbadmin_video_test"]
async fn preserves_analysis_and_retires_output_on_upgrade() -> Result<(), Box<dyn std::error::Error>> {
    use crate::core::{database, settings::Settings};

    let settings = Settings::from_env()?;
    assert_eq!(settings.database.name, "dbadmin_video_test");
    let pool = database::pool(&settings.database);
    let sync = || Box::pin(crate::modules::database::synchronize(&pool, &settings, "test", false));
    let fresh = sync().await?;
    assert_eq!(fresh.verdict, "converged", "{:?}", fresh.issues);
    let catalog = &crate::modules::INITIAL_LLM_CATALOG;
    let models: Vec<(String, i32)> = sqlx::query_as(
        "SELECT m.code, m.id FROM llms m JOIN llm_providers p ON p.id=m.llm_provider_id
         WHERE p.catalog_code=$1",
    )
    .bind(catalog.provider.code)
    .fetch_all(&pool)
    .await?;
    assert_eq!(models.len(), catalog.models.len());
    let profile: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(p) FROM llm_profiles p ORDER BY id LIMIT 1")
            .fetch_one(&pool)
            .await?;
    for &(field, code) in catalog.selections {
        let (_, id) = models.iter().find(|(name, _)| name == code).unwrap();
        assert_eq!(profile[field], *id, "{field} should select {code}");
    }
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
        r#"UPDATE services SET description=replace(description,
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
               AND to_regnamespace('galaris_migration') IS NULL"#,
        )
        .fetch_one(&pool)
        .await?);
    }
    Ok(())
}
