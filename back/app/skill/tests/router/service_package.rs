use super::*;
use crate::app::{
    connection::runtime::MANAGEMENT_SCOPE,
    inference::contracts::InferenceError,
    skill::{
        files::{
            authorize_service_skill, stage_service_skill, validate_service_skill,
            verify_service_skill,
        },
        runtime,
    },
};

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL rust_test after DbAdmin"]
async fn postgres_skill_service_package_create_is_exclusive_and_replay_rechecks_delegation()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (manager, _) = user(&pool, &[]).await;
    let caller = agent(&pool, manager).await;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='skills' RETURNING id",
    )
    .bind(caller)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES($1,$2,'team')",
    )
    .bind(connection)
    .bind(MANAGEMENT_SCOPE)
    .execute(&pool)
    .await?;
    let code = format!("service-synthetic-{}", Uuid::new_v4().simple());
    let path = format!("galaris://skill/{code}/SKILL.md");
    let text = format!("---\nname: {code}\ndescription: Synthetic Service\n---\n\n# Accès\n");
    let bytes = text.as_bytes();
    let fixture = Fixture::new();
    let folder = fixture.path().join(&code);
    let file = folder.join("SKILL.md");
    let exercise = async {
        let mut tx = pool.begin().await?;
        assert!(matches!(
            stage_service_skill(&mut tx, caller, &path, bytes).await,
            Err(InferenceError::Forbidden)
        ));
        assert!(!folder.exists());
        tx.rollback().await?;
        sqlx::query("UPDATE public.connection_params SET param_value='all' WHERE connection_id=$1 AND param_name=$2")
            .bind(connection).bind(MANAGEMENT_SCOPE).execute(&pool).await?;

        let mut tx = pool.begin().await?;
        assert_eq!(
            authorize_service_skill(&mut tx, caller).await.unwrap(),
            connection
        );
        validate_service_skill(&path, bytes).unwrap();
        for wrong in [
            path.replace("service-", ""),
            path.replace("SKILL.md", "other.md"),
            path.replace("/SKILL.md", "/../SKILL.md"),
        ] {
            assert!(validate_service_skill(&wrong, bytes).is_err());
            assert!(matches!(
                stage_service_skill(&mut tx, caller, &wrong, bytes).await,
                Err(InferenceError::Forbidden)
            ));
        }
        let mismatched = b"---\nname: service-wrong\ndescription: Other package\n---\n";
        assert!(validate_service_skill(&path, mismatched).is_err());
        assert!(matches!(
            stage_service_skill(&mut tx, caller, &path, mismatched).await,
            Err(InferenceError::InvalidRequest(_))
        ));
        let (_, guard) = stage_service_skill(&mut tx, caller, &path, bytes)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&file)?, bytes);
        drop(guard);
        tx.rollback().await?;
        assert!(!folder.exists());

        // A directory surviving without a catalogue record must also be preserved.
        std::fs::create_dir(&folder)?;
        std::fs::write(&file, b"unregistered")?;
        let mut tx = pool.begin().await?;
        let (receipt, guard) = stage_service_skill(&mut tx, caller, &path, bytes)
            .await
            .unwrap();
        assert!(receipt.is_null() && guard.is_none());
        tx.commit().await?;
        assert_eq!(std::fs::read(&file)?, b"unregistered");
        std::fs::remove_file(&file)?;
        std::fs::remove_dir(&folder)?;

        let mut tx = pool.begin().await?;
        let (receipt, guard) = stage_service_skill(&mut tx, caller, &path, bytes)
            .await
            .unwrap();
        guard.unwrap().commit(tx, &pool).await.unwrap();
        assert_eq!(receipt["uri"], path);
        assert_eq!(receipt["size"], bytes.len());
        assert_eq!(receipt["revision"], 1);
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT s.creator_agent_id=$2 AND s.label=$1
            AND NOT s.system AND NOT s.global_enabled AND s.revision=1 AND a.active IS NULL
            FROM public.skills s JOIN public.agent_skills a ON a.skill_id=s.id AND a.agent_id=$2
            WHERE s.code=$1 AND s.owner_agent_id IS NULL"
            )
            .bind(&code)
            .bind(caller)
            .fetch_one(&pool)
            .await?
        );
        let mut tx = pool.begin().await?;
        let (replacement, guard) =
            stage_service_skill(&mut tx, caller, &path, format!("{text}Changed").as_bytes())
                .await
                .unwrap();
        assert!(replacement.is_null() && guard.is_none());
        assert_eq!(std::fs::read(&file)?, bytes);
        verify_service_skill(&mut tx, caller, &path, bytes, &receipt)
            .await
            .unwrap();
        std::fs::write(&file, vec![b'x'; bytes.len()])?;
        verify_service_skill(&mut tx, caller, &path, bytes, &receipt)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&file)?, vec![b'x'; bytes.len()]);
        let mut forged = receipt.clone();
        forged["size"] = serde_json::json!(bytes.len() + 1);
        assert!(
            verify_service_skill(&mut tx, caller, &path, bytes, &forged)
                .await
                .is_err()
        );
        std::fs::write(&file, bytes)?;
        sqlx::query("UPDATE public.skills SET revision=2 WHERE code=$1")
            .bind(&code)
            .execute(&mut *tx)
            .await?;
        verify_service_skill(&mut tx, caller, &path, bytes, &receipt)
            .await
            .unwrap();
        tx.rollback().await?;
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(connection)
            .execute(&pool)
            .await?;
        let mut tx = pool.begin().await?;
        assert!(matches!(
            verify_service_skill(&mut tx, caller, &path, bytes, &receipt).await,
            Err(InferenceError::Forbidden)
        ));
        assert!(matches!(
            stage_service_skill(&mut tx, caller, &path, bytes).await,
            Err(InferenceError::Forbidden)
        ));
        tx.rollback().await?;
        // Do not leave a generic catalogue entry pointing to the fixture root.
        sqlx::query("DELETE FROM public.skills WHERE code=$1 AND creator_agent_id=$2 AND owner_agent_id IS NULL")
            .bind(&code).bind(caller).execute(&pool).await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    runtime::with_fixture(fixture.path().to_owned(), exercise).await
}
