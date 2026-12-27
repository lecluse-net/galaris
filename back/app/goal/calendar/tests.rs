use std::{sync::Arc, time::Duration};

use axum::http::StatusCode;
use chrono::{SecondsFormat, TimeDelta};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::goal::router::{
        routes,
        tests::{call, user},
    },
    core::http::AppState,
};

async fn counts(pool: &PgPool, goal: Uuid) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM goal_occurrences WHERE goal_id=$1),
                (SELECT count(*) FROM goal_cycles WHERE goal_id=$1),
                (SELECT count(*) FROM work WHERE goal_id=$1)",
    )
    .bind(goal)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_goal_recurrence_projects_and_recovers_exact_durable_passage()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (owner, editor) = user(&pool, &["GOAL_EDIT"]).await;
    let rules: Vec<_> = [
        "goal.cycle.started", "goal.occurrence_linked", "goal.cycle.work_admitted",
        "goal.cycle.decided", "goal.cycle.continued", "goal.cycle.stopped", "goal.failed",
    ].into_iter().map(|event| json!({
        "key":event, "event":event, "source":"goal", "enabled":true,
        "level":"normal", "actions":["refresh_dream"]
    })).collect();
    let revision: i32 = sqlx::query_scalar(
        "INSERT INTO dream_event_rulesets(id,rules,published_by)
         SELECT coalesce(max(id),0)+1,$1,$2 FROM dream_event_rulesets RETURNING id",
    ).bind(json!(rules)).bind(owner).fetch_one(&pool).await?;
    let engine = crate::app::dream::events::Engine::default();
    engine.refresh(&pool).await?;
    let result = events::with_test_publisher(engine, recurrence(&pool, owner, editor, revision)).await;
    sqlx::query("DELETE FROM dream_event_deliveries d USING dream_event_occurrences e
        WHERE d.occurrence_id=e.id AND e.ruleset_id=$1").bind(revision).execute(&pool).await?;
    sqlx::query("DELETE FROM dream_event_occurrences WHERE ruleset_id=$1").bind(revision).execute(&pool).await?;
    sqlx::query("DELETE FROM dream_event_rulesets WHERE id=$1").bind(revision).execute(&pool).await?;
    result
}

async fn recurrence(
    pool: &PgPool, owner: i32, editor: String, revision: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let pool = pool.clone();
    let signals = async || -> Result<Value, sqlx::Error> {
        sqlx::query_scalar("SELECT coalesce(jsonb_object_agg(event_type,n),'{}') FROM (
            SELECT event_type,count(*) AS n FROM dream_event_occurrences e
            JOIN dream_event_deliveries d ON d.occurrence_id=e.id WHERE e.ruleset_id=$1
            GROUP BY event_type) seen").bind(revision).fetch_one(&pool).await
    };
    let (_, outsider) = user(&pool, &["GOAL_ACCESS", "GOAL_EDIT"]).await;
    let (_, anonymous) = user(&pool, &[]).await;
    let (requester, _) = user(&pool, &[]).await;
    let fixture = Uuid::new_v4().simple();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,max_concurrent_calls,user_id)
         VALUES($1,'http://127.0.0.1:9/v1',2,$2) RETURNING id",
    )
    .bind(format!("Synthetic recurrence provider {fixture}"))
    .bind(requester)
    .fetch_one(&pool)
    .await?;
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label)
         VALUES($1,$2,'synthetic-recurrence','Synthetic recurrence') RETURNING id",
    )
    .bind(provider)
    .bind(format!("recurrence-model-{fixture}"))
    .fetch_one(&pool)
    .await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id)
         VALUES($1,'Synthetic recurrence',now(),now(),$2,$2) RETURNING id",
    ).bind(format!("recurrence-profile-{fixture}")).bind(model).fetch_one(&pool).await?;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id")
            .fetch_one(&pool)
            .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
         VALUES($1,$2,$3,'Synthetic','Recurrence runner','internal',$4) RETURNING id",
    )
    .bind(format!("goal-recur-{fixture}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .fetch_one(&pool)
    .await?;
    sqlx::query("INSERT INTO services (code,label,description,connection_schema,can_disable)
                VALUES ('chat','Chat','Synthetic native Chat','{}',false) ON CONFLICT (code) DO NOTHING")
        .execute(&pool).await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections (service_id,agent_id,active)
         SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let app = routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let uri = format!("http://{}/api/goals", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build()?;
    let at = DateTime::from_timestamp(Utc::now().timestamp() + 5, 0).unwrap();
    let body = |title: &str, active| {
        json!({
            "title":title,"description":"<p>Verify the synthetic recurring inventory.</p>","agent_id":agent,
            "active":active,"cycle_delay_seconds":null,
            "referrer":{"type":"MESSENGER","connection_id":connection,
               "user_id":format!("user:{requester}"),"display_name":"Synthetic requester"},
            "recurrence":{"start_at":at,"timezone":"UTC","frequency":"DAILY","max_lateness_minutes":60}
        })
    };
    let now = |goal: &Value| Uuid::parse_str(goal["id"].as_str().unwrap()).unwrap();
    let (status, recurring) = call(
        &client,
        Method::POST,
        &uri,
        Some(&editor),
        Some(body("Synthetic schedule", true)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{recurring}");
    let goal = now(&recurring);
    assert!(recurring["next_cycle_at"].is_null());
    let (status, dormant) = call(
        &client,
        Method::POST,
        &uri,
        Some(&editor),
        Some(body("Synthetic interrupted schedule", false)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{dormant}");
    let paused_goal = now(&dormant);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM goal_calendar_plans WHERE goal_id=$1")
            .bind(paused_goal)
            .fetch_one(&pool)
            .await?,
        0
    );
    let command = |goal, action| format!("{uri}/{goal}/{action}");
    let (status, active) = call(
        &client,
        Method::POST,
        &command(paused_goal, "resume"),
        Some(&editor),
        Some(json!({"expected_revision":dormant["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{active}");

    let agenda = |start: DateTime<Utc>, end: DateTime<Utc>| {
        format!(
            "{uri}/agenda?agent_id={agent}&start={}&end={}",
            start.to_rfc3339_opts(SecondsFormat::Secs, true),
            end.to_rfc3339_opts(SecondsFormat::Secs, true)
        )
    };
    let url = agenda(at - TimeDelta::seconds(1), at + TimeDelta::hours(2));
    assert_eq!(
        call(&client, Method::GET, &url, Some(&outsider), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(&client, Method::GET, &url, Some(&anonymous), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, horizon) = call(
        &client,
        Method::GET,
        &agenda(at, at + TimeDelta::days(523)),
        Some(&editor),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(horizon["complete"], true);
    assert!(horizon["items"].as_array().unwrap().len() >= 522);
    let get = |response: &Value, id: Uuid| {
        response["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["goal_id"] == json!(id))
            .cloned()
            .unwrap()
    };
    let (status, scheduled) = call(&client, Method::GET, &url, Some(&editor), None).await;
    assert_eq!(status, StatusCode::OK, "{scheduled}");
    assert_eq!(scheduled["items"].as_array().unwrap().len(), 2);
    let planned = get(&scheduled, goal);
    let to_expire = get(&scheduled, paused_goal);
    assert_eq!(planned["state"], "scheduled");
    assert_eq!(planned["projected"], true);
    assert_eq!(counts(&pool, goal).await, (0, 0, 0));

    tokio::time::timeout(Duration::from_secs(8), async {
        while Utc::now() < at + TimeDelta::milliseconds(15) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    // Close the schedule after the passage is due but before the worker has
    // materialized it (an edit/pause while the scheduler was offline).
    let (status, paused) = call(
        &client,
        Method::POST,
        &command(paused_goal, "pause"),
        Some(&editor),
        Some(json!({"expected_revision":active["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    let due = Schedule::load(&pool).await?;
    assert!(due.materialize);
    advance(&pool, &encryption, &mut None, &due).await?;
    assert_eq!(counts(&pool, goal).await, (1, 0, 0));
    assert_eq!(signals().await?, json!({}));
    let (_, waiting) = call(&client, Method::GET, &url, Some(&editor), None).await;
    assert_eq!(get(&waiting, goal)["id"], planned["id"]);
    assert_eq!(get(&waiting, goal)["state"], "waiting");

    // The restarted concurrent workers can use the same materialized
    // passage. Restoration of the exact native referrer is necessary.
    sqlx::query("UPDATE connections SET active=true WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    let (mut first, mut second) = (None, None);
    let waiting = Schedule::load(&pool).await?;
    assert!(waiting.automatic);
    let (left, right) = tokio::join!(
        advance(&pool, &encryption, &mut first, &waiting),
        advance(&pool, &encryption, &mut second, &waiting),
    );
    left?;
    right?;
    advance(&pool, &encryption, &mut None, &waiting).await?;
    assert_eq!(counts(&pool, goal).await, (1, 1, 1));
    assert_eq!(signals().await?, json!({
        "goal.cycle.started":1,"goal.occurrence_linked":1,"goal.cycle.work_admitted":1
    }));
    let (_, linked) = call(&client, Method::GET, &url, Some(&editor), None).await;
    let actual = get(&linked, goal);
    assert_eq!(actual["id"], planned["id"]);
    assert_eq!(actual["scheduled_at"], planned["scheduled_at"]);
    assert_eq!(actual["projected"], false);
    assert_eq!(actual["state"], "queued");
    let (_, detail) = call(
        &client,
        Method::GET,
        &format!("{uri}/{goal}"),
        Some(&editor),
        None,
    )
    .await;
    assert_eq!(
        actual["work_uri"],
        format!(
            "galaris://work/{}",
            detail["current_work_id"].as_str().unwrap()
        )
    );
    assert!(actual["cycle_id"].is_string());

    let recovery_time = at + TimeDelta::minutes(61);
    materialize(&pool, recovery_time).await?;
    materialize(&pool, recovery_time).await?;
    assert_eq!(counts(&pool, paused_goal).await, (1, 0, 0));
    let (_, recovered) = call(&client, Method::GET, &url, Some(&editor), None).await;
    assert_eq!(get(&recovered, paused_goal)["id"], to_expire["id"]);
    assert_eq!(get(&recovered, paused_goal)["state"], "skipped");
    let (status, resumed) = call(
        &client,
        Method::POST,
        &command(paused_goal, "resume"),
        Some(&editor),
        Some(json!({"expected_revision":paused["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    let (plans, open): (i64, i64) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER(WHERE valid_until IS NULL)
        FROM goal_calendar_plans WHERE goal_id=$1",
    )
    .bind(paused_goal)
    .fetch_one(&pool)
    .await?;
    assert_eq!((plans, open), (2, 1));
    let another = async || -> Result<(i32, i32), sqlx::Error> {
        sqlx::query_as(
            "WITH agent AS (
               INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
               SELECT $2,user_id,title_id,'Synthetic','Runner','internal',profile_id FROM agents
               WHERE id=$1 RETURNING id)
             INSERT INTO connections(service_id,agent_id,active)
             SELECT s.id,a.id,true FROM services s CROSS JOIN agent a
             WHERE s.code='chat' RETURNING agent_id,id")
            .bind(agent).bind(format!("auto-{}",Uuid::new_v4().simple())).fetch_one(&pool).await
    };
    let (process_agent, process_connection) = another().await?;
    Box::pin(crate::app::goal::process::tests::verify(
        &pool,
        process_agent,
        requester,
        process_connection,
        &encryption,
    ))
    .await?;
    let (runner, route) = another().await?;
    assert_eq!(signals().await?, json!({
        "goal.cycle.started":4,"goal.occurrence_linked":4,"goal.cycle.work_admitted":1,
        "goal.cycle.decided":3,"goal.cycle.continued":2,"goal.cycle.stopped":1,"goal.failed":1
    }));
    let start = async |delay: Value, parent: Value| {
        let body = json!({"agent_id":runner,"title":"Automatic inventory","description":"<p>Verify inventory.</p>",
            "referrer":{"type":"MESSENGER","connection_id":route,
             "user_id":format!("user:{requester}"),"display_name":"Synthetic requester"},
            "cycle_delay_seconds":delay,"parent_goal_id":parent});
        let (status, result) = call(&client, Method::POST, &uri, Some(&editor), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{result}");
        now(&result)
    };
    let timed = start(json!(0), Value::Null).await;
    let child = start(Value::Null, json!(timed)).await;
    Box::pin(automatic::verify(&pool, &encryption, runner, timed, child)).await?;
    // Exercise the standalone HTTP routes used by the self-learning tab.
    let mut tx = pool.begin().await?;
    let review =
        crate::app::goal::initialize_retrospective(&mut tx, owner, agent, &Default::default())
            .await
            .expect("create review")
            .unwrap();
    tx.commit().await?;
    let endpoint = format!("{uri}/{review}");
    let (status, mut current) = call(&client, Method::GET, &endpoint, Some(&editor), None).await;
    assert_eq!(status, StatusCode::OK, "{current}");
    for action in ["pause", "resume", "edit", "run-now", "pause"] {
        let mut data = json!({"expected_revision": current["revision"]});
        if action == "resume" {
            let (denied, _) = call(
                &client,
                Method::POST,
                &command(review, "run-now"),
                Some(&editor),
                Some(data.clone()),
            )
            .await;
            assert_eq!(denied, StatusCode::CONFLICT);
        }
        let (method, url) = if action == "edit" {
            data["recurrence"] = current["recurrence"].clone();
            data["recurrence"]["frequency"] = json!("MONTHLY");
            data["recurrence"]["interval"] = json!(2);
            (Method::PUT, endpoint.clone())
        } else {
            (Method::POST, command(review, action))
        };
        let (status, updated) = call(&client, method, &url, Some(&editor), Some(data)).await;
        assert_eq!(status, StatusCode::OK, "{action}: {updated}");
        assert_eq!(
            updated["status"],
            if action == "pause" {
                "PAUSED"
            } else {
                "ACTIVE"
            }
        );
        if action == "run-now" {
            assert_eq!(updated["recurrence"]["frequency"], "MONTHLY");
            assert_eq!(updated["recurrence"]["interval"], 2);
            assert!(updated["manual_run_requested_at"].is_string());
        }
        current = updated;
    }
    // Catch up a single five-day outage in two bounded pages. Two workers
    // starting with the same plan must not emit the same passage twice.
    let plan: Uuid = sqlx::query_scalar(
        "SELECT id FROM goal_calendar_plans WHERE goal_id=$1 AND valid_until IS NULL",
    ).bind(goal).fetch_one(&pool).await?;
    let after_outage = at + TimeDelta::days(5);
    assert_eq!(materialize_plan(&pool, after_outage, plan, goal, 2).await?, 2);
    let (left, right) = tokio::join!(
        materialize_plan(&pool, after_outage, plan, goal, MATERIALIZE_LIMIT),
        materialize_plan(&pool, after_outage, plan, goal, MATERIALIZE_LIMIT),
    );
    assert_eq!(left? + right?, 3);
    let passages: Vec<(Uuid,String)> = sqlx::query_as(
        "SELECT id,state FROM goal_occurrences WHERE plan_id=$1 ORDER BY scheduled_at",
    ).bind(plan).fetch_all(&pool).await?;
    let expected: Vec<_> = ["linked", "skipped", "skipped", "skipped", "skipped", "waiting"]
        .into_iter().enumerate()
        .map(|(index,state)| (passage_id(plan, at + TimeDelta::days(index as i64)),state.to_owned()))
        .collect();
    assert_eq!(passages, expected);
    server.abort();
    Ok(())
}
mod automatic;
