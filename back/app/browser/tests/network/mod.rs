use super::*;
#[cfg(galaris_server)]
use uuid::Uuid;

#[test]
fn executor_token_and_human_preview_restrictions() {
    let secret = "synthetic-browser-credential-only-for-tests";
    let mut headers = HeaderMap::new();
    headers.insert("authorization", "Bearer synthetic".parse().unwrap());
    assert!(!authenticated(&headers, secret));
    headers.insert("x-galaris-browser-token", secret.parse().unwrap());
    assert!(authenticated(&headers, secret));
    assert!(!authenticated(
        &headers,
        "different-synthetic-credential-for-tests"
    ));
    let target =
        Destination::parse("https://a.example.test", &["93.184.215.14".into()]).unwrap();
    assert!(actions(&target, "GET", None).unwrap().is_empty());
    assert_eq!(actions(&target, "POST", None).unwrap(), ["post"]);
    let local =
        Destination::parse("http://a.example.test", &["::ffff:127.0.0.1".into()]).unwrap();
    assert_eq!(
        actions(&local, "GET", None).unwrap_err(),
        "local_network_blocked"
    );
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_browser_network_reuses_one_prompt_and_rechecks_decisions()
-> Result<(), Box<dyn std::error::Error>> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut db = pool.begin().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *db)
            .await?,
        "rust_test"
    );
    let code = format!("browser-{}", Uuid::new_v4().simple());
    let agent: i32 = sqlx::query_scalar(
        "WITH person AS (
            INSERT INTO public.users(email,hashed_password,is_active,language)
            VALUES($1,'synthetic',true,'fr') RETURNING id
         ), title AS (
            INSERT INTO public.titles(label,gender) VALUES($2,'N') RETURNING id
         ), role_row AS (
            INSERT INTO public.roles(code) VALUES($2) RETURNING id
         ), grants AS (
            INSERT INTO public.role_privileges(role_id,privilege_id)
            SELECT role_row.id,p.id FROM role_row CROSS JOIN public.privileges p
            WHERE p.code IN ('CHAT_SEND','PERMISSION_DECIDE')
         ), assigned AS (
            INSERT INTO public.assignments(user_id,role_id,is_default)
            SELECT person.id,role_row.id,true FROM person CROSS JOIN role_row
         )
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,person.id,title.id,'Synthetic','Browser' FROM person CROSS JOIN title RETURNING id",
    ).bind(format!("{code}@example.invalid")).bind(&code).fetch_one(&mut *db).await?;
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema)
                 VALUES('chat','Chat','','{}'),('browser','Browser','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *db).await?;
    sqlx::query(
        "UPDATE public.services SET global_params='{}' WHERE code IN ('browser','chat')",
    )
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.connections(agent_id,service_id,active)
                 SELECT $1,id,true FROM public.services WHERE code IN ('browser','chat')",
    )
    .bind(agent)
    .execute(&mut *db)
    .await?;
    let target = || {
        Destination::parse("https://A.example.test/path", &["93.184.215.14".into()]).unwrap()
    };
    for _ in 0..2 {
        let response = agent_decision(&mut db, agent, target(), "POST")
            .await
            .unwrap();
        assert_eq!(response.code, "permission_required");
        assert_eq!(
            response.permission_keys,
            ["browser:v1:post:https://a.example.test:443"]
        );
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.messenger_interactions
         WHERE agent_id=$1 AND kind='remembered_permission' AND metadata->>'always_key'=$2
           AND title='Demande d’autorisation' AND jsonb_array_length(options)=4",
    )
    .bind(agent)
    .bind(ALL)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(count, 1);
    for allowed in [true, false] {
        sqlx::query("UPDATE public.permission_decisions SET allowed=$2,answered_at=now() WHERE agent_id=$1")
            .bind(agent).bind(allowed).execute(&mut *db).await?;
        assert_eq!(
            agent_decision(&mut db, agent, target(), "POST")
                .await
                .unwrap()
                .allowed,
            allowed
        );
    }
    // A broad approval must never mask an explicit method denial. A
    // global refusal also wins over an explicitly approved method.
    sqlx::query(
        "INSERT INTO public.permission_decisions(id,agent_id,permission_key,approver_user_id,
            question,allowed,answered_at)
         SELECT gen_random_uuid(),id,$2,user_id,'Synthetic global',true,now()
         FROM public.agents WHERE id=$1",
    )
    .bind(agent).bind(ALL).execute(&mut *db).await?;
    let rejected = agent_decision(&mut db, agent, target(), "POST").await.unwrap();
    assert_eq!(rejected.code, "permission_denied");
    assert_eq!(rejected.permission_keys, ["browser:v1:post:https://a.example.test:443"]);
    sqlx::query("UPDATE public.permission_decisions SET allowed=(permission_key<>$2) WHERE agent_id=$1")
        .bind(agent).bind(ALL).execute(&mut *db).await?;
    let rejected = agent_decision(&mut db, agent, target(), "POST").await.unwrap();
    assert_eq!(rejected.code, "permission_denied");
    assert_eq!(rejected.permission_keys, [ALL]);
    sqlx::query("DELETE FROM public.permission_decisions WHERE agent_id=$1 AND permission_key=$2")
        .bind(agent).bind(ALL).execute(&mut *db).await?;
    sqlx::query(
        "UPDATE public.connections SET active=false
         WHERE agent_id=$1 AND service_id=(SELECT id FROM public.services WHERE code='chat')",
    )
    .bind(agent)
    .execute(&mut *db)
    .await?;
    for _ in 0..2 {
        assert_eq!(
            agent_decision(&mut db, agent, target(), "PUT")
                .await
                .unwrap()
                .code,
            "permission_required"
        );
    }
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.messenger_interactions i
         JOIN public.permission_decisions p ON p.interaction_id=i.id
         WHERE i.agent_id=$1 AND i.status='QUEUED' AND i.kind='remembered_permission'
         AND i.metadata->>'permission_decision_id'=p.id::text
         AND i.metadata->>'always_key'=$2 AND p.allowed IS NULL",
    )
    .bind(agent)
    .bind(ALL)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(queued, 1);
    db.rollback().await?;
    Ok(())
}
