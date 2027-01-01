use super::*;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_external_worker_fair_discovery() {
    #[cfg(not(galaris_server))]
    crate::app::process::capabilities::external::register("n8n");
    #[cfg(galaris_server)]
    crate::subscribe_process_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        "rust_test"
    );
    let marker = Uuid::new_v4().simple().to_string();
    let (first, second, definition): (i32,i32,i32) = sqlx::query_as(
        "WITH usr AS (INSERT INTO public.users(email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id),
         title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','X') RETURNING id),
         agents AS (INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
             SELECT $2::text||n,usr.id,title.id,'Test','Agent'
             FROM usr,title,generate_series(1,2) n RETURNING id),
         service AS (INSERT INTO public.services(code,label,description,connection_schema)
             VALUES($2,'Synthetic','','{}') RETURNING id),
         config AS (INSERT INTO public.share_configs(id,resource_kind)
             VALUES(gen_random_uuid(),'process') RETURNING id),
         definition AS (INSERT INTO public.process_definitions(service_id,engine_process_id,
             label,share_id,share_kind)
             SELECT service.id,$2,'Synthetic',config.id,'process' FROM service,config RETURNING id)
         SELECT min(agents.id),max(agents.id),(SELECT id FROM definition) FROM agents"
    ).bind(format!("{marker}@example.invalid")).bind(&marker).fetch_one(&mut *tx).await.unwrap();
    // Keep all rows private to this transaction, including intentionally
    // invalid combinations. They must never reach an actual webhook.
    let mut ids = Vec::new();
    for (agent, snapshot, engine, status, delay, leased) in [
        (first, json!({}), "n8n", "pending", -300, None),
        (
            first,
            json!({"authorization_permit":"legacy"}),
            "n8n",
            "pending",
            -300,
            None,
        ),
        (
            first,
            json!({"access":"assignment","request_key":"missing"}),
            "n8n",
            "pending",
            -300,
            None,
        ),
        (
            first,
            json!({"access":"delegated"}),
            "n8n",
            "pending",
            -300,
            None,
        ),
        (first, json!({}), "galaris", "pending", -300, None),
        (first, json!({}), "n8n", "done", -300, None),
        (first, json!({}), "n8n", "pending", 300, None),
        (first, json!({}), "n8n", "pending", -300, Some(1)),
        (first, json!({}), "n8n", "pending", -200, Some(60)),
        (first, json!({}), "n8n", "pending", -100, None),
        (first, json!({}), "n8n", "pending", -100, None),
        (first, json!({}), "n8n", "pending", -100, None),
        (first, json!({}), "n8n", "pending", -100, None),
        (second, json!({}), "n8n", "pending", -50, None),
    ] {
        let access = if ids.is_empty() { "unassigned" } else { "user" };
        let id: i32 = sqlx::query_scalar(
            "WITH run AS (
               INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,
                                               correlation_id,callback_token,launch_snapshot)
               VALUES(gen_random_uuid(),$1,$2,$3,gen_random_uuid()::text,'synthetic',
                      jsonb_build_object('access',$5::text)||$4::jsonb)
               RETURNING id)
             INSERT INTO public.process_start_jobs(run_id,status,available_at,locked_at)
             SELECT id,$6,now()+make_interval(secs=>$7::integer),
                    now()-make_interval(secs=>$8::integer) FROM run RETURNING id",
        )
        .bind(definition)
        .bind(agent)
        .bind(engine)
        .bind(snapshot)
        .bind(access)
        .bind(status)
        .bind(delay)
        .bind(leased)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        ids.push(id);
    }
    let (long, _) = discover(&mut *tx, 120.0).await.unwrap();
    assert_eq!(long, [ids[9], ids[13], ids[10], ids[11]]);
    let (short, _) = discover(&mut *tx, 0.1).await.unwrap();
    assert_eq!(short, [ids[8], ids[13], ids[9], ids[10]]);
    sqlx::query("UPDATE public.process_start_jobs SET status='done' WHERE id=ANY($1) AND id<>$2")
        .bind(&ids).bind(ids[8]).execute(&mut *tx).await.unwrap();
    let lease: DateTime<Utc> = sqlx::query_scalar(
        "SELECT locked_at+interval '240 seconds' FROM public.process_start_jobs WHERE id=$1",
    ).bind(ids[8]).fetch_one(&mut *tx).await.unwrap();
    let (ready, deadline) = discover(&mut *tx, 120.0).await.unwrap();
    assert!(!ready.contains(&ids[8]));
    assert_eq!(deadline, Some(lease));
    tx.rollback().await.unwrap();
}
