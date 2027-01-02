use super::*;
use crate::app::memory::projection;
use sqlx::PgPool;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

async fn process(pool: &PgPool, kind: &str, id: &str) -> Result<()> {
    let job: Uuid = sqlx::query_scalar(
        "SELECT id FROM public.memory_automation_jobs WHERE kind='source_projection'
         AND payload->>'source_kind'=$1 AND payload->>'source_id'=$2 AND status='pending'
         ORDER BY created_at,id LIMIT 1",
    )
    .bind(kind)
    .bind(id)
    .fetch_one(pool)
    .await?;
    projection::sources::tick(pool, Some(job)).await?;
    let (status, error): (String, Option<String>) =
        sqlx::query_as("SELECT status,last_error FROM public.memory_automation_jobs WHERE id=$1")
            .bind(job)
            .fetch_one(pool)
            .await?;
    assert_eq!(status, "success", "{error:?}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_agent_goal_source_projections_preserve_revisions_and_scope() -> Result<()>
{
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, user, email) = seed_agent(&mut tx).await?;
    let role = library_state::seed_reader(&mut tx, user, &["MEMORY_ACCESS"]).await?;
    sqlx::query("UPDATE public.agents SET job_description='<p>Synthetic password=do-not-copy</p>',personality='<p>Calm</p>' WHERE id=$1")
        .bind(agent).execute(&mut *tx).await?;
    projection::stage_agent_profiles(&mut tx, &[agent]).await?;
    // A scan that finds a deferred projection must keep its deadline even
    // when the configured interval between empty scans is much longer.
    sqlx::query("UPDATE memory_automation_jobs SET available_at=clock_timestamp()+interval '1 second'
                 WHERE kind='source_projection' AND payload->>'source_id'=$1")
        .bind(agent.to_string()).execute(&mut *tx).await?;
    tx.commit().await?;
    let poll = std::time::Duration::from_secs(10);
    let mut clock = crate::app::signals::MEMORY_SOURCE.clock(poll);
    clock.tick().await;
    tokio::time::timeout(
        std::time::Duration::from_secs(4),
        crate::app::memory::indexing::wait_for_jobs(&pool, &mut clock, &["source_projection"], poll),
    ).await?;
    process(&pool, "agent", &agent.to_string()).await?;
    let profile: (Uuid, i32, String) = sqlx::query_as(
        "SELECT m.id,m.revision,m.content FROM public.agents a
        JOIN public.memory_items m ON m.id=a.memory_item_id AND m.owner_agent_id=a.id
        WHERE a.id=$1 AND m.read_only AND m.source_managed AND m.managed_source_kind='agent'",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    assert!(profile.2.contains("password=[redacted]") && !profile.2.contains("do-not-copy"));
    assert!(profile.2.contains("<p>Calm</p>"));
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE public.agents SET memory_item_id=NULL WHERE id=$1")
        .bind(agent)
        .execute(&mut *tx)
        .await?;
    projection::stage_agent_profiles(&mut tx, &[agent]).await?;
    tx.commit().await?;
    process(&pool, "agent", &agent.to_string()).await?;
    assert_eq!(
        sqlx::query_as::<_, (Uuid, i32)>(
            "SELECT m.id,m.revision FROM public.agents a
        JOIN public.memory_items m ON m.id=a.memory_item_id WHERE a.id=$1"
        )
        .bind(agent)
        .fetch_one(&pool)
        .await?,
        (profile.0, profile.1)
    );

    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"role_id":role,"exp":Utc::now().timestamp()+180}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api/memory/browse", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::memory::routes().with_state(state)).await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let browse = |keyword: &'static str| {
        client
            .post(&endpoint)
            .bearer_auth(&token)
            .json(&json!({"agent_id":agent,"keyword":keyword,"node_kinds":["memory"]}))
            .send()
    };
    let page = browse("profile")
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(page["hits"][0]["item"]["id"], json!(profile.0), "{page}");
    assert_eq!(page["hits"][0]["item"]["access"]["can_write"], false);

    let goal = Uuid::new_v4();
    let doc = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES ($1,'document')")
        .bind(doc)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.documents
        (id,share_id,share_kind,title,provider_code,resource_id,content_hash,owner_agent_id,content,media_type,deletion_protected)
        VALUES ($1,$1,'document','Synthetic tracker','native',$1::uuid::text,
            repeat('0',64),$2,'<p>Synthetic progress</p>','text/html',true)").bind(doc).bind(agent).execute(&mut *tx).await?;
    let initial:Value=sqlx::query_scalar("INSERT INTO public.goals
       (id,agent_id,title,description,tracking_document_id) VALUES($1,$2,'Synthetic Goal','<p>First objective</p>',$3)
       RETURNING jsonb_build_array(revision,updated_at,updated_by)").bind(goal).bind(agent).bind(doc).fetch_one(&mut *tx).await?;
    let cycle: Uuid = sqlx::query_scalar(
        "INSERT INTO public.goal_cycles(id,goal_id,sequence,progress_summary)
        VALUES(gen_random_uuid(),$1,1,'Report **confirmed**') RETURNING id",
    )
    .bind(goal)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    projection::enqueue_document_projections(&pool, &[], &[goal]).await?;
    process(&pool, "goal", &goal.to_string()).await?;
    let (parent, revision): (Uuid, Value) = sqlx::query_as(
        "SELECT g.memory_item_id,jsonb_build_array(g.revision,g.updated_at,g.updated_by)
         FROM public.goals g JOIN public.memory_items m ON m.id=g.memory_item_id
         WHERE g.id=$1 AND m.managed_source_kind='goal' AND m.owner_agent_id=g.agent_id
            AND m.content LIKE '%Synthetic progress%' AND m.content NOT LIKE '%confirmed%'",
    ).bind(goal).fetch_one(&pool).await?;
    assert_eq!(revision, initial);
    let mut tx = pool.begin().await?;
    let goal_key = ("goal".to_owned(), goal.to_string());
    for all in [false, true] {
        assert_eq!(projection::sources::rebuild::targets(&mut tx, all).await?.contains(&goal_key), all);
    }
    sqlx::query("UPDATE public.goals SET memory_item_id=NULL WHERE id=$1")
        .bind(goal).execute(&mut *tx).await?;
    assert!(projection::sources::rebuild::targets(&mut tx, false).await?.contains(&goal_key));
    for recreate in [false, true] {
        assert!(projection::sources::sync(
            &mut tx, &json!({"source_kind":"goal","source_id":goal}), recreate
        ).await.is_ok());
        let current: Uuid = sqlx::query_scalar("SELECT memory_item_id FROM public.goals WHERE id=$1")
            .bind(goal).fetch_one(&mut *tx).await?;
        assert_eq!(current != parent, recreate);
    }
    tx.rollback().await?;

    // A previous release stored a read-only report linked to the Goal.
    let old_report = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items
         (id,owner_agent_id,resource_id,content_hash,source_managed,read_only,managed_source_kind,
          managed_source_ref,media_type,content,metadata)
         VALUES($1,$2,$1::uuid::text,repeat('0',64),true,true,'goal_cycle',$3,
                'text/html','<p>Legacy report</p>',$4)",
    ).bind(old_report).bind(agent).bind(format!("goal-cycle:{cycle}"))
        .bind(json!({"goal_id":goal,"goal_cycle_id":cycle})).execute(&pool).await?;
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,projection_key,projection_version)
         VALUES(gen_random_uuid(),$1,$2,'cycle_of','goal.cycle_membership',1)",
    ).bind(old_report).bind(parent).execute(&pool).await?;
    assert!(projection::sources::retire_cycle_reports(&pool).await? >= 1);
    assert_eq!(projection::sources::retire_cycle_reports(&pool).await?, 0);
    sqlx::query(
        "INSERT INTO public.goal_cycles(id,goal_id,sequence)
         SELECT gen_random_uuid(),$1,seq FROM generate_series(2,101) seq",
    ).bind(goal).execute(&pool).await?;
    projection::enqueue_document_projections(&pool, &[], &[goal]).await?;
    process(&pool, "goal", &goal.to_string()).await?;
    let counts: (i64, bool, bool, bool) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.goal_cycles WHERE goal_id=$1),
                EXISTS(SELECT FROM public.goals g JOIN public.memory_items m ON g.memory_item_id=m.id
                    WHERE g.id=$1 AND m.id=$2),
                EXISTS(SELECT FROM public.memory_items WHERE owner_agent_id=$3 AND managed_source_kind='goal_cycle'),
                EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$4)",
    ).bind(goal).bind(parent).bind(agent).bind(old_report).fetch_one(&pool).await?;
    assert_eq!(counts, (101, true, false, false));
    let page = browse("confirmed").await?.error_for_status()?.json::<Value>().await?;
    assert!(page["hits"].as_array().unwrap().is_empty(), "{page}");
    sqlx::query("UPDATE public.goals SET deleted_at=now() WHERE id=$1")
        .bind(goal)
        .execute(&pool)
        .await?;
    projection::enqueue_document_projections(&pool, &[], &[goal]).await?;
    process(&pool, "goal", &goal.to_string()).await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.memory_items WHERE id=$1 OR metadata->>'goal_id'=$2)"
        )
        .bind(parent)
        .bind(goal.to_string())
        .fetch_one(&pool)
        .await?
    );
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE public.agents SET deleted_at=now() WHERE id=$1")
        .bind(agent)
        .execute(&mut *tx)
        .await?;
    projection::stage_agent_archive(&mut tx, agent).await?;
    tx.commit().await?;
    process(&pool, "agent", &agent.to_string()).await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.memory_items WHERE id=$1)"
        )
        .bind(profile.0)
        .fetch_one(&pool)
        .await?
    );
    server.abort();
    Ok(())
}
