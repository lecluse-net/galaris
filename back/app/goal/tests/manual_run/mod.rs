use axum::http::StatusCode;
use jsonwebtoken::{EncodingKey, Header, encode};
use reqwest::{Client, Method};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;

use super::*;
use crate::{
    app::goal::router::{
        routes,
        tests::{call, user},
    },
    core::{http::AppState, params},
};

async fn untouched(pool: &PgPool, goal: Uuid, requester: i32, receipt: &Receipt) {
    let rows: (i64, i64, i64, i64, DateTime<Utc>, Uuid) = sqlx::query_as(
        "SELECT
          (SELECT count(*) FROM work WHERE goal_id=g.id),
          (SELECT count(*) FROM goal_cycles WHERE goal_id=g.id),
          (SELECT count(*) FROM goal_occurrences WHERE goal_id=g.id),
          (SELECT count(*) FROM llm_inferences WHERE requester_user_id=$2),
          g.manual_run_requested_at,r.id
         FROM goals g JOIN goal_manual_runs r ON r.goal_id=g.id WHERE g.id=$1",
    )
    .bind(goal)
    .bind(requester)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(rows, (0, 0, 0, 0, receipt.requested_at, receipt.id));
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_goal_manual_admission_preserves_scope_capacity_and_recovers_atomically()
-> Result<(), Box<dyn std::error::Error>> {
    manual_admission(false).await?;
    manual_admission(true).await
}

async fn manual_admission(external: bool) -> Result<(), Box<dyn std::error::Error>> {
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
    let fixture = Uuid::new_v4().simple();
    let (owner, _) = user(&pool, &[]).await;
    let (requester, _) = user(&pool, &[]).await;
    let (operator, union_token) = user(&pool, &["GOAL_EDIT", "AGENT_MANAGE_ALL"]).await;
    let (foreign, _) = user(&pool, &["GOAL_EDIT", "AGENT_MANAGE_ALL"]).await;
    let role: i32 = sqlx::query_scalar("SELECT role_id FROM assignments WHERE user_id=$1")
        .bind(operator)
        .fetch_one(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO assignments (user_id,role_id,is_default)
                 SELECT $1,role_id,false FROM assignments WHERE user_id=$2",
    )
    .bind(operator)
    .bind(foreign)
    .execute(&pool)
    .await?;
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(operator)
        .fetch_one(&pool)
        .await?;

    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,max_concurrent_calls,user_id)
         VALUES($1,'http://127.0.0.1:9/v1',2,$2) RETURNING id",
    )
    .bind(format!("Synthetic manual Goal provider {fixture}"))
    .bind(requester)
    .fetch_one(&pool)
    .await?;
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label)
         VALUES($1,$2,'synthetic-manual','Synthetic manual Goal') RETURNING id",
    )
    .bind(provider)
    .bind(format!("manual-model-{fixture}"))
    .fetch_one(&pool)
    .await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id)
         VALUES($1,'Synthetic manual Goal',now(),now(),$2,$2) RETURNING id",
    ).bind(format!("manual-profile-{fixture}")).bind(model).fetch_one(&pool).await?;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id")
            .fetch_one(&pool)
            .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
         VALUES($1,$2,$3,'Synthetic','Manual runner','internal',$4) RETURNING id",
    )
    .bind(format!("manual-goal-agent-{fixture}"))
    .bind(owner)
    .bind(title)
    .bind(profile)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO services (code,label,description,connection_schema,can_disable)
         VALUES ('chat','Chat','Synthetic native Chat','{}',false) ON CONFLICT (code) DO NOTHING",
    )
    .execute(&pool)
    .await?;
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
    let key = params::auth_key(&pool, &encryption).await?;
    let bearer = encode(
        &Header::default(),
        &json!({
            "sub":email,"user_id":operator,"auth_version":0,"role_id":role,
            "exp":Utc::now().timestamp()+300,
        }),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )?;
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
    let channels = params::stored_value(&pool, "MESSENGER_ENABLED_CHANNELS").await?;
    let (connection, identity) = if external {
        let relay: i32 = sqlx::query_scalar(
            "WITH service AS (
                INSERT INTO services(code,label,description,connection_schema,messenger_config)
                VALUES($1,$1,'','{}','{\"service\":\"matrix\"}') RETURNING id
             ) INSERT INTO connections(agent_id,service_id,active) SELECT $2,id,true FROM service RETURNING id",
        )
        .bind(format!("relay_{fixture}"))
        .bind(agent)
        .fetch_one(&pool)
        .await?;
        let identity = "@reviewer:example.invalid";
        sqlx::query(
            "WITH room AS (
                INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
                VALUES(gen_random_uuid(),$1,'review','Review','direct','text') RETURNING id
             ), person AS (
                INSERT INTO messenger_users(id,service_id,external_id,display_name,is_ai,galaris_user_id)
                SELECT gen_random_uuid(),service_id,$2,'Remote reviewer',false,$3 FROM connections WHERE id=$1
                RETURNING id
             ) INSERT INTO messenger_room_users(room_id,user_id,role)
                SELECT room.id,person.id,'member' FROM room,person",
        )
        .bind(relay)
        .bind(identity)
        .bind(requester)
        .execute(&pool)
        .await?;
        let lookup = format!("{uri}/referrers/messenger?agent_id={agent}&q=remote%20reviewer");
        sqlx::query("UPDATE params SET value='[\"internal\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
            .execute(&pool).await?;
        assert_eq!(call(&client, Method::GET, &lookup, Some(&bearer), None).await.1, json!([]));
        sqlx::query("UPDATE params SET value='[\"matrix\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
            .execute(&pool).await?;
        let (status, options) = call(&client, Method::GET, &lookup, Some(&bearer), None).await;
        assert_eq!(status, StatusCode::OK, "{options}");
        assert_eq!(options[0]["connection_id"], relay);
        assert_eq!(options[0]["user_id"], identity);
        assert_eq!(options[0]["platform"], "matrix");
        (relay, identity.to_owned())
    } else {
        (connection, format!("user:{requester}"))
    };
    let description = "<p>Verify the <strong>synthetic inventory</strong>.</p><ul><li>Count units</li><li>Report discrepancies</li></ul>";
    let (status, goal) = call(&client, Method::POST, &uri, Some(&bearer), Some(json!({
        "title":"Synthetic manual launch","description":description,
        "agent_id":agent,"referrer":{"type":"MESSENGER","connection_id":connection,
           "user_id":identity,"display_name":"Synthetic requester"}
    }))).await;
    assert_eq!(status, StatusCode::CREATED, "{goal}");
    assert_eq!(goal["requester_user_id"], requester);
    if external {
        assert_eq!(goal["referrer"]["platform"], "matrix");
    }
    assert_eq!(goal["description"], description);
    let goal_id = Uuid::parse_str(goal["id"].as_str().unwrap())?;
    let detail = format!("{uri}/{goal_id}");
    let launch = format!("{detail}/run-now");
    let (status, queued) = call(
        &client,
        Method::POST,
        &launch,
        Some(&bearer),
        Some(json!({"expected_revision":goal["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{queued}");
    assert!(queued["manual_run_requested_at"].is_string());
    assert!(queued["current_work_id"].is_null());
    assert!(Schedule::load(&pool).await?.manual);
    let receipt = candidates(&pool)
        .await?
        .into_iter()
        .find(|row| row.goal_id == goal_id)
        .unwrap();
    assert_eq!(
        (
            receipt.operator_user_id,
            receipt.operator_role_id,
            receipt.manager_user_id
        ),
        (operator, Some(role), owner)
    );
    assert!(receipt.global_scope);
    let original_receipt = receipt;
    let (status, category) = call(
        &client,
        Method::POST,
        &format!("{uri}/categories"),
        Some(&bearer),
        Some(json!({"label":"Pending review"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{category}");
    let (status, tagged) = call(
        &client,
        Method::PUT,
        &detail,
        Some(&bearer),
        Some(
            json!({"expected_revision":queued["revision"],"category_id":category["id"],
                    "title":queued["title"],"description":queued["description"],
                    "tracking_content":queued["tracking_content"]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tagged}");
    assert_eq!(tagged["category_id"], category["id"]);
    assert_eq!(
        tagged["manual_run_requested_at"],
        queued["manual_run_requested_at"]
    );
    let pending = candidates(&pool)
        .await?
        .into_iter()
        .find(|r| r.goal_id == goal_id)
        .unwrap();
    assert_eq!(pending.id, original_receipt.id);
    assert_eq!(pending.goal_revision, original_receipt.goal_revision + 1);
    let status = call(
        &client, Method::PUT, &detail, Some(&bearer),
        Some(json!({"expected_revision":tagged["revision"],"tracking_content":"<p>New instruction</p>"})),
    ).await.0;
    assert_eq!(status, StatusCode::CONFLICT);
    let category_uri = format!("{uri}/categories/{}", category["id"]);
    let status = call(&client, Method::DELETE, &category_uri, Some(&bearer), None)
        .await
        .0;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, queued) = call(&client, Method::GET, &detail, Some(&bearer), None).await;
    assert_eq!(status, StatusCode::OK, "{queued}");
    assert!(queued["category_id"].is_null());
    let receipt = candidates(&pool)
        .await?
        .into_iter()
        .find(|r| r.goal_id == goal_id)
        .unwrap();
    assert_eq!(receipt.id, original_receipt.id);
    assert_eq!(receipt.requested_at, original_receipt.requested_at);
    assert_eq!(receipt.operator_user_id, original_receipt.operator_user_id);
    assert_eq!(receipt.operator_role_id, original_receipt.operator_role_id);
    assert_eq!(
        receipt.operator_auth_version,
        original_receipt.operator_auth_version
    );
    assert_eq!(receipt.goal_revision, original_receipt.goal_revision + 2);
    let (status, repeated) = call(
        &client,
        Method::POST,
        &launch,
        Some(&bearer),
        Some(json!({"expected_revision":queued["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{repeated}");
    untouched(&pool, goal_id, requester, &receipt).await;

    // Both the recorded selected role and the referrer can become invalid
    // while no process is running. The user's other role cannot rescue it.
    sqlx::query(
        "UPDATE assignments SET deleted_at=clock_timestamp() WHERE user_id=$1 AND role_id=$2",
    )
    .bind(operator)
    .bind(role)
    .execute(&pool)
    .await?;
    assert_eq!(
        attempt(&pool, &encryption, &receipt).await?,
        Admission::Deferred
    );
    untouched(&pool, goal_id, requester, &receipt).await;
    assert_eq!(
        call(&client, Method::GET, &detail, Some(&union_token), None)
            .await
            .0,
        StatusCode::OK
    );
    sqlx::query("UPDATE assignments SET deleted_at=NULL WHERE user_id=$1 AND role_id=$2")
        .bind(operator)
        .bind(role)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    assert_eq!(
        attempt(&pool, &encryption, &receipt).await?,
        Admission::Deferred
    );
    untouched(&pool, goal_id, requester, &receipt).await;
    sqlx::query("UPDATE connections SET active=true WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    if external {
        sqlx::query("UPDATE users SET invitation_pending=true WHERE id=$1")
            .bind(requester).execute(&pool).await?;
        assert_eq!(attempt(&pool, &encryption, &receipt).await?, Admission::Deferred);
        untouched(&pool, goal_id, requester, &receipt).await;
        sqlx::query("UPDATE users SET invitation_pending=false WHERE id=$1")
            .bind(requester).execute(&pool).await?;
    }

    let settings: Option<String> =
        sqlx::query_scalar("SELECT value FROM params WHERE name='goal.runtime.settings'")
            .fetch_one(&pool)
            .await?;
    sqlx::query("UPDATE params SET value=$1 WHERE name='goal.runtime.settings'")
        .bind(r#"{"globally_paused":true}"#)
        .execute(&pool)
        .await?;
    assert_eq!(
        attempt(&pool, &encryption, &receipt).await?,
        Admission::Deferred
    );
    untouched(&pool, goal_id, requester, &receipt).await;
    // Ordinary Goal still runs while self-learning alone is paused. Manual
    // scheduling is not constrained by the automatic processing windows.
    sqlx::query("UPDATE params SET value=$1 WHERE name='goal.runtime.settings'")
        .bind(r#"{"goals_paused":false,"self_learning_paused":true,"schedule_enabled":true,"schedule":[]}"#)
        .execute(&pool).await?;

    let limit: Option<String> = sqlx::query_scalar(
        "SELECT value FROM params WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER'",
    )
    .fetch_one(&pool)
    .await?;
    sqlx::query("UPDATE params SET value='1' WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER'")
        .execute(&pool)
        .await?;
    let blocker = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO work(id,label,status,ai,cost,agent_id,lease_token,lease_owner,lease_expires_at)
         VALUES($1,'Occupied synthetic slot','EXEC',false,0,$2,$3,'fixture',clock_timestamp()+interval '60 seconds')",
    ).bind(blocker).bind(agent).bind(Uuid::new_v4()).execute(&pool).await?;
    assert_eq!(
        attempt(&pool, &encryption, &receipt).await?,
        Admission::Deferred
    );
    untouched(&pool, goal_id, requester, &receipt).await;
    sqlx::query("DELETE FROM work WHERE id=$1")
        .bind(blocker)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE params SET value=$1 WHERE name='WORK_SCHEDULER_MAX_CONCURRENCY_PER_USER'")
        .bind(limit)
        .execute(&pool)
        .await?;

    let mut interrupted = pool.begin().await?;
    let Admission::Started(work) = reserve(&pool, &mut interrupted, &encryption, &receipt).await?
    else {
        panic!("admission should succeed when capacity is available");
    };
    untouched(&pool, goal_id, requester, &receipt).await;
    interrupted.rollback().await?;
    untouched(&pool, goal_id, requester, &receipt).await;

    // Start two workers from the persisted receipt, without replaying POST.
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(serve_manual_runs(
        pool.clone(),
        encryption.clone(),
        shutdown.clone(),
    ));
    let peer = tokio::spawn(serve_manual_runs(
        pool.clone(),
        encryption.clone(),
        shutdown.clone(),
    ));
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let (_, row) = call(&client, Method::GET, &detail, Some(&bearer), None).await;
            if row["current_work_id"] == json!(work) {
                assert!(row["manual_run_requested_at"].is_null());
                assert!(row["next_cycle_at"].is_null());
                break;
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    })
    .await?;
    shutdown.cancel();
    worker.await?;
    peer.await?;
    assert_eq!(
        attempt(&pool, &encryption, &receipt).await?,
        Admission::Obsolete
    );
    let (status, cycles) = call(
        &client,
        Method::GET,
        &format!("{detail}/cycles"),
        Some(&bearer),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cycles}");
    assert_eq!(cycles["total"], 1);
    assert_eq!(cycles["items"][0]["id"], json!(receipt.id));
    assert_eq!(cycles["items"][0]["work_id"], json!(work));
    let linked: (Uuid, Uuid, i32, i64, i64, i64, i64, bool) = sqlx::query_as(
        "SELECT c.id,w.id,w.requester_user_id,
            (SELECT count(*) FROM work WHERE goal_id=c.goal_id),
            (SELECT count(*) FROM goal_occurrences WHERE cycle_id=c.id AND state='linked'),
            (SELECT count(*) FROM llm_inferences WHERE requester_user_id=$3),
            (SELECT count(*) FROM goal_manual_runs WHERE goal_id=c.goal_id),
            EXISTS (SELECT FROM work_attempts a
                 JOIN llm_inferences i ON i.id=(a.data#>>'{native_text,inference_id}')::uuid
                 WHERE a.work_id=w.id AND a.attempt_number=1 AND a.lease_token=w.lease_token
                   AND i.requester_user_id=$3 AND i.request->>'purpose'='agent.dispatch')
         FROM goal_cycles c JOIN work w ON w.id=c.work_id
         WHERE c.goal_id=$1 AND c.trigger_kind='MANUAL' AND c.status='RUNNING'
           AND c.sequence=1 AND w.goal_id=$1
           AND w.data->>'goal_cycle_id'=$2::uuid::text",
    )
    .bind(goal_id)
    .bind(receipt.id)
    .bind(requester)
    .fetch_one(&pool)
    .await?;
    assert_eq!(linked, (receipt.id, work, requester, 1, 1, 1, 0, true));
    let original: String = sqlx::query_scalar("SELECT data->>'_original_demand' FROM work WHERE id=$1")
        .bind(work)
        .fetch_one(&pool)
        .await?;
    assert_eq!(original, description);
    assert_eq!(
        call(
            &client,
            Method::POST,
            &launch,
            Some(&bearer),
            Some(json!({"expected_revision":queued["revision"]}))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE params SET value=$1 WHERE name='goal.runtime.settings'")
        .bind(settings)
        .execute(&pool)
        .await?;
    if external {
        sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
            .bind(channels).execute(&pool).await?;
    }
    server.abort();
    Ok(())
}
