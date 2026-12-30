use sqlx::{PgConnection, PgPool};

use super::migrate_legacy_service;
use crate::core::dbadmin::DbAdminError;

async fn run(db: &mut PgConnection, sql: &'static str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sql).execute(db).await?;
    Ok(())
}

async fn fresh_pool() -> Result<PgPool, Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await?;
    assert_eq!(database, "rust_test");
    Ok(pool)
}

async fn verify_transfer(db: &mut PgConnection) -> Result<(), Box<dyn std::error::Error>> {
    for _ in 0..2 {
        migrate_legacy_service(db).await?;
        run(db, include_str!("../../legacy_service_migration/verify.sql")).await?;
    }
    Ok(())
}

async fn reject(db: &mut PgConnection, scenario: &str) -> Result<(), Box<dyn std::error::Error>> {
    run(db, "SAVEPOINT synthetic_voice_rejection").await?;
    let result = migrate_legacy_service(db).await;
    run(db, "ROLLBACK TO SAVEPOINT synthetic_voice_rejection").await?;
    let Err(DbAdminError::Database(sqlx::Error::Database(cause))) = result else {
        panic!("expected a PostgreSQL rejection: {result:?}");
    };
    assert!(cause.message().contains(scenario), "{cause:?}");
    let original_ledger: bool = sqlx::query_scalar(
        "SELECT a.service_id=b.origin AND to_jsonb(a)-'service_id'-'connection_id'=b.ledger
         FROM public.service_action_authorizations a, voice_fixture_before b
         WHERE a.operation_key='synthetic-voice-history'",
    )
    .fetch_one(&mut *db)
    .await?;
    assert!(original_ledger);
    Ok(())
}

#[tokio::test]
#[ignore = "requires PostgreSQL rust_test initialized by Native DbAdmin"]
async fn postgres_voice_retirement_preserves_consent_and_refuses_unmapped_data()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = fresh_pool().await?;
    let mut tx = pool.begin().await?;
    run(&mut tx, include_str!("fixture.sql")).await?;

    run(&mut tx, "CREATE TABLE public.synthetic_voice_ref(service_id integer REFERENCES public.services(id) ON DELETE CASCADE);
                   INSERT INTO public.synthetic_voice_ref SELECT origin FROM voice_fixture_before").await?;
    reject(&mut tx, "unmapped relation").await?;
    let reference_survives: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.synthetic_voice_ref)")
            .fetch_one(&mut *tx)
            .await?;
    assert!(reference_survives);
    run(&mut tx, "DROP TABLE public.synthetic_voice_ref").await?;

    run(&mut tx, "INSERT INTO public.connection_params(connection_id,param_name,param_value)
                   SELECT c.id,'voice.auto_answer','false' FROM public.connections c JOIN public.services s ON s.id=c.service_id
                   JOIN public.agents a ON a.id=c.agent_id WHERE s.code='conversation' AND a.code='synthetic-voice-active'").await?;
    reject(&mut tx, "conflicting auto-answer settings").await?;
    run(&mut tx, "DELETE FROM public.connection_params p USING public.connections c, public.services s, public.agents a
                    WHERE p.connection_id=c.id AND c.service_id=s.id AND c.agent_id=a.id AND s.code='conversation'
                        AND a.code='synthetic-voice-active' AND p.param_name='voice.auto_answer'").await?;

    verify_transfer(&mut tx).await?;
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires PostgreSQL rust_test initialized by Native DbAdmin"]
async fn postgres_voice_retirement_to_chat_preserves_the_native_channel_opt_out()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = fresh_pool().await?;
    let mut tx = pool.begin().await?;
    run(&mut tx, include_str!("fixture.sql")).await?;
    run(&mut tx, include_str!("../../legacy_service_migration/direct_chat.sql")).await?;
    verify_transfer(&mut tx).await?;
    tx.rollback().await?;
    Ok(())
}
