use crate::{
    app::memory::project_process,
    core::{database, settings::Settings},
};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

async fn agent(db: &mut PgConnection) -> Result<i32, sqlx::Error> {
    let code = format!("process-{}", Uuid::new_v4().simple());
    sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id),
              manager AS (INSERT INTO public.users(email,hashed_password,is_active)
                  VALUES($1,'unused',true) RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,manager.id,title.id,'Synthetic','Operator' FROM manager,title RETURNING id",
    )
    .bind(format!("{code}@example.invalid"))
    .bind(code)
    .fetch_one(db)
    .await
}

async fn run(
    db: &mut PgConnection,
    process: i32,
    launcher: i32,
    sequence: i32,
    status: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,
             callback_token,status,input,output,launch_snapshot,finished_at)
         SELECT gen_random_uuid(),d.id,$2,s.code,gen_random_uuid()::text,'synthetic-callback',
                $3,$4,$5,jsonb_build_object('process_label',d.label),now()+make_interval(secs=>$6::integer)
         FROM public.process_definitions d JOIN public.services s ON s.id=d.service_id
         WHERE d.id=$1 RETURNING id",
    )
    .bind(process)
    .bind(launcher)
    .bind(status)
    .bind(json!({"private":"input-marker"}))
    .bind(json!({"report":"Synthetic report published","api_key":"sensitive-marker"}))
    .bind(sequence)
    .fetch_one(db)
    .await
}

async fn live_runs(db: &mut PgConnection, launcher: i32) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT (metadata->>'process_run_id')::uuid FROM public.memory_items
         WHERE owner_agent_id=$1 AND managed_source_kind='process_run' AND deleted_at IS NULL
         ORDER BY 1",
    )
    .bind(launcher)
    .fetch_all(db)
    .await
}

async fn visible(db: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "SELECT EXISTS(SELECT FROM public.memory_items m WHERE m.id=$1 AND m.deleted_at IS NULL ",
        include_str!("../../../../memory/process_visibility.sql"),
        ")"
    ))
    .bind(id)
    .fetch_one(db)
    .await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_dream_process_projection_keeps_private_sanitized_history_until_archived()
-> Result<(), Box<dyn std::error::Error>> {
    let env = Settings::from_env()?;
    assert_eq!(env.app_env, "test");
    assert_eq!(env.database.name, "rust_test");
    let pool = database::pool(&env.database);
    let mut tx = pool.begin().await?;
    let owner = agent(&mut tx).await?;
    let peer = agent(&mut tx).await?;
    let process: i32 = sqlx::query_scalar(
        "WITH engine AS (
             INSERT INTO public.services(code,label,description,connection_schema)
             VALUES($1,'Synthetic engine','','{}') RETURNING id
         ), config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES(gen_random_uuid(),'process') RETURNING id
         )
         INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,
             label,description,share_id,share_kind)
         SELECT $2,engine.id,gen_random_uuid()::text,'Synthetic publication',
                'Publish a report',config.id,'process' FROM engine,config RETURNING id",
    )
    .bind(format!("workflow-{}", Uuid::new_v4().simple()))
    .bind(owner)
    .fetch_one(&mut *tx)
    .await?;
    let definition = process.to_string();
    assert_eq!(
        project_process(&mut tx, "definition", &definition).await?,
        1
    );
    let failed = run(&mut tx, process, owner, 99, "error").await?;
    assert_eq!(
        project_process(&mut tx, "run", &failed.to_string()).await?,
        0
    );
    assert!(live_runs(&mut tx, owner).await?.is_empty());

    let first = run(&mut tx, process, owner, 0, "success").await?;
    let separate = run(&mut tx, process, peer, 0, "success").await?;
    for id in [first, first, separate] {
        assert_eq!(project_process(&mut tx, "run", &id.to_string()).await?, 1);
    }
    let source: Uuid = sqlx::query_scalar(
        "SELECT id FROM public.memory_items WHERE managed_source_kind='process_definition'
         AND managed_source_ref=$1 AND source_managed AND read_only AND owner_agent_id=$2
         AND owner_user_id IS NULL AND deleted_at IS NULL",
    )
    .bind(format!("process_definition:{process}"))
    .bind(owner)
    .fetch_one(&mut *tx)
    .await?;
    for (id, launcher) in [(first, owner), (separate, peer)] {
        let (content, record, linked): (String, String, bool) = sqlx::query_as(
            "SELECT m.content,to_jsonb(m)::text,EXISTS(
                SELECT FROM public.memory_links l WHERE l.source_item_id=m.id
                  AND l.target_item_id=$3 AND l.relation_type='result_of' AND l.deleted_at IS NULL)
             FROM public.memory_items m WHERE m.managed_source_kind='process_run'
               AND m.managed_source_ref=$1 AND m.owner_agent_id=$2 AND m.owner_user_id IS NULL
               AND m.source_managed AND m.read_only AND m.deleted_at IS NULL",
        )
        .bind(format!("process_run:{id}"))
        .bind(launcher)
        .bind(source)
        .fetch_one(&mut *tx)
        .await?;
        assert!(content.contains("Synthetic report published"));
        for marker in ["input-marker", "sensitive-marker", "synthetic-callback"] {
            assert!(!record.contains(marker));
        }
        assert_eq!(linked, launcher == owner);
    }

    // Keep all 21 successful results, with no eviction of the first launch.
    // The more recent failure stays excluded and each owner remains isolated.
    let mut recent = vec![first];
    for sequence in 1..=20 {
        let id = run(&mut tx, process, owner, sequence, "success").await?;
        assert_eq!(project_process(&mut tx, "run", &id.to_string()).await?, 1);
        recent.push(id);
    }
    recent.sort_unstable();
    assert!(!live_runs(&mut tx, owner).await?.contains(&failed));
    assert_eq!(live_runs(&mut tx, owner).await?, recent);
    assert_eq!(live_runs(&mut tx, peer).await?, vec![separate]);

    // Replaying an older launch after reassignment must not leave the
    // procedure connected to results belonging to its former owner.
    assert!(visible(&mut tx, source).await?);
    sqlx::query("UPDATE public.process_definitions SET agent_id=$2 WHERE id=$1")
        .bind(process)
        .bind(peer)
        .execute(&mut *tx)
        .await?;
    assert!(!visible(&mut tx, source).await?);
    for id in [recent[0], separate] {
        assert_eq!(project_process(&mut tx, "run", &id.to_string()).await?, 1);
    }
    let linked: Vec<(i32, i32, Uuid)> = sqlx::query_as(
        "SELECT d.owner_agent_id,m.owner_agent_id,(m.metadata->>'process_run_id')::uuid
         FROM public.memory_items d
         JOIN public.memory_links l ON l.target_item_id=d.id AND l.relation_type='result_of'
         JOIN public.memory_items m ON m.id=l.source_item_id
         WHERE d.managed_source_ref=$1 AND d.deleted_at IS NULL
           AND m.deleted_at IS NULL AND l.deleted_at IS NULL",
    )
    .bind(format!("process_definition:{process}"))
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(linked, vec![(peer, peer, separate)]);

    sqlx::query("UPDATE public.process_runs SET deleted_at=now() WHERE id=$1")
        .bind(separate)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        project_process(&mut tx, "run", &separate.to_string()).await?,
        0
    );
    assert!(live_runs(&mut tx, peer).await?.is_empty());
    assert_eq!(live_runs(&mut tx, owner).await?, recent);
    sqlx::query("UPDATE public.process_definitions SET deleted_at=now() WHERE id=$1")
        .bind(process)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        project_process(&mut tx, "definition", &definition).await?,
        0
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.memory_items
                WHERE managed_source_ref=$1 AND deleted_at IS NULL)",
        )
        .bind(format!("process_definition:{process}"))
        .fetch_one(&mut *tx)
        .await?
    );
    tx.rollback().await?;
    Ok(())
}
