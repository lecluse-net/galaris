use super::*;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL rust_test after DbAdmin"]
async fn postgres_renaming_skills_reuses_service_accounts_and_explicit_delegations() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let mut tx = pool.begin().await.unwrap();
    let prefix = format!("skill-{}", Uuid::new_v4());
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
          VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{prefix}@example.invalid"))
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES($1,'N') RETURNING id",
    )
    .bind(&prefix)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    // The entire fixture rolls back, including temporary renaming of a seeded canonical Service.
    sqlx::query("UPDATE public.services SET code=$1 WHERE code='skills'")
        .bind(&prefix)
        .execute(&mut *tx)
        .await
        .unwrap();
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
          VALUES('skill_management','Synthetic Skills','Fixture','{}') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let canonical: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
          VALUES('skills','Synthetic collision','Fixture','{}') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(rename(&mut tx).await.is_err());
    assert!(!complete(&mut tx).await.unwrap());
    sqlx::query("DELETE FROM public.services WHERE id=$1")
        .bind(canonical)
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut accounts = Vec::new();
    for (index, active) in [true, true, true, false].into_iter().enumerate() {
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents(user_id,title_id,first_name,last_name,code)
              VALUES($1,$2,'Synthetic','Owner',$3) RETURNING id",
        )
        .bind(user)
        .bind(title)
        .bind(format!("{prefix}-{index}"))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let connection: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(agent_id,service_id,active)
              VALUES($1,$2,$3) RETURNING id",
        )
        .bind(agent)
        .bind(id)
        .bind(active)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        accounts.push(connection);
    }
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
          VALUES($1,$3,'personal'),($2,$4,'team')",
    )
    .bind(accounts[1])
    .bind(accounts[2])
    .bind(MANAGEMENT_SCOPE)
    .bind(LEGACY_SCOPE)
    .execute(&mut *tx)
    .await
    .unwrap();
    let attached: i32 = sqlx::query_scalar(
        "INSERT INTO public.service_function_state(service_id,function_name,enabled)
          VALUES($1,'fixture_read',false) RETURNING id",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    rename(&mut tx).await.unwrap();
    assert!(complete(&mut tx).await.unwrap());
    rename(&mut tx).await.unwrap();
    let actual: i32 = sqlx::query_scalar("SELECT id FROM public.services WHERE code='skills'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(actual, id);
    let actual: i32 =
        sqlx::query_scalar("SELECT service_id FROM public.service_function_state WHERE id=$1")
            .bind(attached)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(actual, id);
    let scopes: Vec<(i32, String)> = sqlx::query_as(
        "SELECT connection_id,param_value FROM public.connection_params
            WHERE connection_id=ANY($1) AND param_name=$2 ORDER BY connection_id",
    )
    .bind(&accounts)
    .bind(MANAGEMENT_SCOPE)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        scopes,
        vec![
            (accounts[0], "all".to_owned()),
            (accounts[1], "personal".to_owned()),
            (accounts[2], "team".to_owned())
        ]
    );
    tx.rollback().await.unwrap();
}
