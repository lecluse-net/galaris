use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{AppState, routes};

async fn user(pool: &PgPool, name: &str, grants: &[&str]) -> (i32, i32, String) {
    let tag = Uuid::new_v4().simple().to_string();
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users (email,hashed_password,is_active) VALUES ($1,'synthetic',true) RETURNING id",
    ).bind(format!("conversation-{name}-{tag}@example.invalid")).fetch_one(pool).await.unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("conversation-{name}-{tag}"))
        .fetch_one(pool)
        .await
        .unwrap();
    let rows = sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code=ANY($2)")
        .bind(role).bind(grants).execute(pool).await.unwrap();
    assert_eq!(rows.rows_affected(), grants.len() as u64);
    sqlx::query("INSERT INTO assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(id)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let token = format!("ut_conversation_{tag}");
    sqlx::query("INSERT INTO user_tokens(user_id,label,token_encrypted,token_hash,enabled) VALUES($1,'Synthetic Conversation','synthetic',$2,true)")
        .bind(id).bind(hex::encode(Sha256::digest(token.as_bytes()))).execute(pool).await.unwrap();
    (id, role, token)
}

async fn body(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, expected, "{text}");
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
#[ignore = "requires PostgreSQL rust_test initialized by Native DbAdmin"]
async fn postgres_conversation_history_http_filters_inputs_and_rechecks_scope() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (owner, role, owner_token) = user(&pool, "owner", &["CONVERSATION_ACCESS"]).await;
    let (_, _, outsider) = user(&pool, "outsider", &["CONVERSATION_CONTROL"]).await;
    let (_, _, manager) = user(
        &pool,
        "manager",
        &["CONVERSATION_CONTROL", "AGENT_MANAGE_ALL"],
    )
    .await;
    let (_, _, denied) = user(&pool, "denied", &["AGENT_MANAGE_ALL"]).await;
    let marker = Uuid::new_v4().simple().to_string();
    let service_code = format!("monitor-{marker}");
    let service: i32 = sqlx::query_scalar("INSERT INTO services (code,label,description,connection_schema) VALUES ($1,'Synthetic Conversation','', '{}') RETURNING id")
        .bind(&service_code).fetch_one(&pool).await.unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles (label,gender) VALUES ('Synthetic Conversation','X') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar("INSERT INTO agents (user_id,title_id,code,first_name,last_name) VALUES($1,$2,$3,'Synthetic','Conversation') RETURNING id")
        .bind(owner).bind(title).bind(&service_code).fetch_one(&pool).await.unwrap();
    let connection: i32 = sqlx::query_scalar("INSERT INTO connections (service_id,agent_id,active,singleton_key) VALUES($1,$2,false,0) RETURNING id")
        .bind(service).bind(agent).fetch_one(&pool).await.unwrap();
    let room = Uuid::new_v4();
    sqlx::query("INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type) VALUES($1,$2,'synthetic-room','Synthetic room','direct','text')")
        .bind(room).bind(connection).execute(&pool).await.unwrap();
    let turn = Uuid::new_v4();
    sqlx::query("INSERT INTO conversation_rounds(id,room_id,status,last_error) VALUES($1,$2,'SUCCEEDED','recovered')")
        .bind(turn).bind(room).execute(&pool).await.unwrap();
    for (n, role, text, response_sequence) in [
        (2, "input", "Synthetic second line", None),
        (1, "input", "Synthetic first line", None),
        (1, "output", "Synthetic reply", Some(1)),
    ] {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,text)
            VALUES($1,$2,$3,'synthetic',$4,$5,$6,$7)")
            .bind(id).bind(connection).bind(service).bind(id.to_string()).bind(if role == "input" { "inbound" } else { "outbound" })
            .bind(room).bind(text).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO conversation_round_messages(round_id,message_id,role,sequence,response_sequence) VALUES($1,$2,$3,$4,$5)")
            .bind(turn).bind(id).bind(role).bind(n).bind(response_sequence).execute(&pool).await.unwrap();
    }
    let app = routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/conversations/messages",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    crate::core::tls::install_default();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let list = |token: &str, query: &str| http.get(format!("{url}{query}")).bearer_auth(token);
    body(http.get(&url), StatusCode::UNAUTHORIZED).await;
    body(list(&denied, ""), StatusCode::FORBIDDEN).await;
    let scoped_out = body(
        list(&outsider, &format!("?agent_id={agent}")),
        StatusCode::OK,
    )
    .await;
    assert_eq!(scoped_out["total"], 0);
    assert_eq!(scoped_out["summary"]["idle"], 0);
    let query = format!(
        "?agent_id={agent}&status=IDLE&active=false&search=synthetic&channel_kind=synthetic&page_size=1"
    );
    let page = body(list(&owner_token, &query), StatusCode::OK).await;
    assert_eq!(page["total"], 2);
    assert_eq!(
        page["summary"],
        json!({"idle":1,"running":0,"errors":0,"ready":0})
    );
    let item = &page["items"][0];
    assert_eq!(item["round_id"], turn.to_string());
    assert_eq!(item["aggregated_message_count"], 2);
    assert_eq!(item["response_text"], "Synthetic reply");
    assert!(item["response_error"].is_null());
    let next = body(list(&manager, &format!("{query}&page=2")), StatusCode::OK).await;
    assert_ne!(next["items"][0]["id"], item["id"]);
    assert_eq!(next["total"], 2);
    let errors = body(
        list(&manager, &format!("{query}&errors_only=1")),
        StatusCode::OK,
    )
    .await;
    assert_eq!(errors["total"], 0);
    assert_eq!(errors["summary"]["idle"], 1);
    let all = body(list(&owner_token, "?page_size=501"), StatusCode::OK).await;
    assert_eq!(all["total"], 2);
    assert_eq!(all["items"].as_array().unwrap().len(), 2);
    let extended = body(
        list(&owner_token, "?date_from=0000-01-01&date_to=%2B10000-12-31"),
        StatusCode::OK,
    )
    .await;
    assert_eq!(extended["total"], 2);
    let no_match = format!("?search={}&channel_kind={}", "x".repeat(201), "z".repeat(101));
    let empty = body(list(&owner_token, &no_match), StatusCode::OK).await;
    assert_eq!(empty["total"], 0);
    for invalid in ["?page_size=0", "?page_size=-1", "?active=maybe", "?status=FROZEN",
        "?date_from=2025-02-29", "?date_to=-10000-01-01"] {
        body(
            list(&owner_token, invalid),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    // Exercise the same roles through the remaining monitoring routes.
    let base = url.trim_end_matches("/messages");
    let round = format!("{base}/rounds/{turn}");
    let active = format!("{base}/agents/{agent}/active-work");
    body(
        http.get(&active).bearer_auth(&owner_token),
        StatusCode::FORBIDDEN,
    )
    .await;
    body(
        http.get(&round).bearer_auth(&outsider),
        StatusCode::NOT_FOUND,
    )
    .await;
    body(
        http.delete(&round).bearer_auth(&owner_token),
        StatusCode::FORBIDDEN,
    )
    .await;
    let (reviewer, _, monitor) = user(&pool, "monitor", &["WORK_ACCESS", "PROCESS_READ"]).await;
    body(
        http.get(&active).bearer_auth(&monitor),
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_ne!(reviewer, owner);
    sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('WORK_ACCESS','PROCESS_READ')")
        .bind(role).execute(&pool).await.unwrap();
    let work = Uuid::new_v4();
    sqlx::query("INSERT INTO work(id,agent_id,label,ai,cost,paused,data)
        VALUES($1,$2,'Waiting',true,0,true,'{\"pause_reasons\":[\"clarify\"],\"clarification_questions\":[\"Which planet?\"]}'),
          (gen_random_uuid(),$2,'Hidden',true,0,true,'{\"pause_reasons\":[\"user\"]}')")
        .bind(work).bind(agent).execute(&pool).await.unwrap();
    // Native Process policy is checked for both participants.
    sqlx::query("WITH sharing AS (
        INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id
    ), definition AS (
        INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,code,share_id,share_kind)
        SELECT $1,$2,$3,'Synthetic process',$3,id,'process' FROM sharing RETURNING id
    ), run AS (
        INSERT INTO process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status)
        SELECT gen_random_uuid(),id,$1,'galaris',$3,'synthetic-token','running' FROM definition RETURNING id
    ), node AS (
        INSERT INTO process_node_runs(id,run_id,node_key,occurrence,status)
        SELECT gen_random_uuid(),id,'ask','ask:0','waiting' FROM run RETURNING id
    ) INSERT INTO process_node_attempts(id,node_run_id,number,status,prompt)
        SELECT gen_random_uuid(),id,1,'human_waiting','Choose a moon' FROM node")
        .bind(agent).bind(service).bind(&service_code).execute(&pool).await.unwrap();
    let snapshot = body(http.get(&active).bearer_auth(&owner_token), StatusCode::OK).await;
    assert_eq!(snapshot["total"], 2);
    assert_eq!(snapshot["items"][1]["operational_state"], "WAITING");
    assert_eq!(snapshot["items"][1]["waits"][0]["question"], "Choose a moon");
    assert_eq!(snapshot["items"][0]["operational_state"], "WAITING");
    assert_eq!(
        snapshot["items"][0]["waits"][0]["question"],
        "Which planet?"
    );
    let objective = "Which planet?".repeat(32);
    sqlx::query("UPDATE work SET objective=$2 WHERE id=$1")
        .bind(work)
        .bind(&objective)
        .execute(&pool)
        .await
        .unwrap();
    let question = "Choose a moon".repeat(200);
    sqlx::query(
        "UPDATE process_node_attempts a SET prompt=$2
         FROM process_node_runs n JOIN process_runs r ON r.id=n.run_id
         WHERE n.id=a.node_run_id AND r.correlation_id=$1 AND n.node_key='ask'",
    )
    .bind(&service_code)
    .bind(&question)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO process_node_runs(id,run_id,node_key,occurrence,status)
         SELECT gen_random_uuid(),r.id,'extra-'||n,'extra:'||n,'ready'
         FROM process_runs r CROSS JOIN generate_series(1,100) n WHERE r.correlation_id=$1",
    )
    .bind(&service_code)
    .execute(&pool)
    .await
    .unwrap();
    let expanded = body(
        http.get(format!("{active}?page_size=501")).bearer_auth(&owner_token),
        StatusCode::OK,
    )
    .await;
    assert_eq!(expanded["items"][0]["objective"], objective);
    let waits = expanded["items"][1]["waits"].as_array().unwrap();
    assert_eq!(waits.len(), 101);
    assert!(waits.iter().any(|wait| wait["question"] == question));
    body(
        http.get(format!("{active}?page_size=0")).bearer_auth(&owner_token),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let link = Uuid::new_v4();
    sqlx::query("INSERT INTO conversation_work_links (id,round_id,work_id,action_key,notification_state,notification_attempt_count)
        VALUES($1,$2,$3,'synthetic','UNKNOWN',3)").bind(link).bind(turn).bind(work).execute(&pool).await.unwrap();
    let detail = body(http.get(&round).bearer_auth(&owner_token), StatusCode::OK).await;
    assert_eq!(detail["response_text"], "Synthetic reply");
    assert_eq!(detail["rendered_input"].as_array().unwrap().len(), 2);
    assert_eq!(detail["unknown_notifications"][0]["attempt_number"], 3);
    let topic = Uuid::new_v4();
    sqlx::query("INSERT INTO topics(id,title) VALUES($1,'Synthetic topic')")
        .bind(topic)
        .execute(&pool)
        .await
        .unwrap();
    let assigned = body(
        http.put(format!("{round}/topic"))
            .bearer_auth(&manager)
            .json(&json!({"topic_id":topic})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(assigned["topic_id"], topic.to_string());
    let export = body(
        http.get(format!("{round}/dataset"))
            .bearer_auth(&owner_token),
        StatusCode::OK,
    )
    .await;
    assert_eq!(export["round"]["topic_id"], topic.to_string());
    assert_eq!(export["messages"].as_array().unwrap().len(), 3);
    let resolve = |data: Value| {
        http.post(format!("{round}/delivery-resolution"))
            .bearer_auth(&manager)
            .json(&data)
    };
    for (attempt, status) in [
        (2, StatusCode::CONFLICT),
        (3, StatusCode::OK),
        (3, StatusCode::OK),
    ] {
        body(
            resolve(
                json!({"decision":"SKIPPED","evidence":"OK","notification":{
            "kind":"work","link_id":link,"attempt_number":attempt}}),
            ),
            status,
        )
        .await;
    }
    body(
        resolve(json!({"decision":"SKIPPED","evidence":"Different verification","notification":{
            "kind":"work","link_id":link,"attempt_number":3}})),
        StatusCode::CONFLICT,
    )
    .await;
    sqlx::query("UPDATE conversation_rounds SET delivery_state='UNKNOWN' WHERE id=$1")
        .bind(turn)
        .execute(&pool)
        .await
        .unwrap();
    for invalid in ["  ", "proof\0data"] {
        body(
            resolve(json!({"decision":"DELIVERED","evidence":invalid})),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    let evidence = "Synthetic verification".repeat(100);
    let verified = json!({"decision":"DELIVERED","evidence":evidence});
    let (first, second) = tokio::join!(
        body(resolve(verified.clone()), StatusCode::OK),
        body(resolve(verified), StatusCode::OK)
    );
    assert_eq!(first["delivery_state"], "DELIVERED");
    assert_eq!(second["unknown_notifications"], json!([]));
    let receipts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM conversation_delivery_resolutions WHERE round_id=$1),
                (SELECT count(*) FROM conversation_notification_resolutions WHERE work_link_id=$2 AND attempt_number=3)",
    )
    .bind(turn)
    .bind(link)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(receipts, (1, 1));
    let saved: String = sqlx::query_scalar(
        "SELECT evidence FROM conversation_delivery_resolutions WHERE round_id=$1",
    )
    .bind(turn)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(saved, evidence);
    body(
        resolve(json!({"decision":"SKIPPED","evidence":"Synthetic verification"})),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(
        http.delete(&round)
            .bearer_auth(&manager)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    body(
        http.get(&round).bearer_auth(&manager),
        StatusCode::NOT_FOUND,
    )
    .await;
    let preserved: (i64, bool) = sqlx::query_as(
        "SELECT count(*),EXISTS(SELECT FROM work WHERE id=$2)
        FROM messenger_messages WHERE messenger_room_id=$1",
    )
    .bind(room)
    .bind(work)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(preserved, (3, true));
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    body(list(&owner_token, &query), StatusCode::FORBIDDEN).await;
    server.abort();
}
