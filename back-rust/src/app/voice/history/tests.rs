use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{AppState, routes};

mod dataset;

async fn user(pool: &PgPool, name: &str, grants: &[&str]) -> (i32, i32, String) {
    let tag = Uuid::new_v4().simple().to_string();
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users (email,hashed_password,is_active) VALUES ($1,'synthetic',true) RETURNING id",
    ).bind(format!("voice-{name}-{tag}@example.invalid")).fetch_one(pool).await.unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("voice-{name}-{tag}"))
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
    let token = format!("ut_voice_{tag}");
    sqlx::query("INSERT INTO user_tokens(user_id,label,token_encrypted,token_hash,enabled) VALUES($1,'Synthetic Voice history','synthetic',$2,true)")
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
async fn postgres_voice_history_http_replays_filtered_transcripts_and_rechecks_scope() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (owner, role, owner_token) = user(&pool, "owner", &["VOICE_HISTORY_ACCESS"]).await;
    let (outsider_id, _, outsider) = user(&pool, "outsider", &["VOICE_HISTORY_CONTROL"]).await;
    let (_, manager_role, manager) = user(
        &pool,
        "manager",
        &["VOICE_HISTORY_CONTROL", "AGENT_MANAGE_ALL"],
    )
    .await;
    let (_, _, denied) = user(&pool, "denied", &["AGENT_MANAGE_ALL"]).await;
    let marker = Uuid::new_v4().simple().to_string();
    let service_code = format!("voice-history-{marker}");
    let service: i32 = sqlx::query_scalar("INSERT INTO services (code,label,description,connection_schema) VALUES ($1,'Synthetic Voice','', '{}') RETURNING id")
        .bind(&service_code).fetch_one(&pool).await.unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles (label,gender) VALUES ('Synthetic Voice','X') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar("INSERT INTO agents (user_id,title_id,code,first_name,last_name) VALUES($1,$2,$3,'Synthetic','Voice') RETURNING id")
        .bind(owner).bind(title).bind(&service_code).fetch_one(&pool).await.unwrap();
    let connection: i32 = sqlx::query_scalar("INSERT INTO connections (service_id,agent_id,active,singleton_key) VALUES($1,$2,false,0) RETURNING id")
        .bind(service).bind(agent).fetch_one(&pool).await.unwrap();
    let room = Uuid::new_v4();
    let finished = Uuid::new_v4();
    let live = Uuid::new_v4();
    let turn = Uuid::new_v4();
    let interrupted = Uuid::new_v4();
    let topic = Uuid::new_v4();
    sqlx::query("INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type) VALUES($1,$2,'synthetic-room','Synthetic room','direct','audio')")
        .bind(room).bind(connection).execute(&pool).await.unwrap();
    let (caller, ai) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query("INSERT INTO messenger_users(id,service_id,agent_id,external_id,display_name,is_ai) VALUES($1,$3,NULL,'fixture-caller','Synthetic Caller',false),($2,$3,$4,'fixture-agent','Private Agent Identity',true)")
        .bind(caller).bind(ai).bind(service).bind(agent).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO messenger_room_users(room_id,user_id) VALUES($1,$2),($1,$3)")
        .bind(room)
        .bind(caller)
        .bind(ai)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO voice_sessions(id,messenger_room_id,status,started_at,finished_at,error) VALUES
             ($1,$3,'COMPLETED','2030-01-03T11:00:00Z','2030-01-03T11:00:20Z',null),
             ($2,$3,'ACTIVE','2030-01-03T11:05:00Z',null,null)")
        .bind(finished).bind(live).bind(room).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO topics(id,title) VALUES($1,'Synthetic topic')")
        .bind(topic)
        .execute(&pool)
        .await
        .unwrap();
    let execution = json!({"result":"Synthetic result", "messages":[]});
    sqlx::query("INSERT INTO conversation_rounds(id,room_id,voice_session_id,sequence,status, topic_id, execution_result,effective_objective)
                 VALUES($1,$3,$4,2,'COMPLETED',$5,$6,'Synthetic objective'),($2,$3,$4,1,'INTERRUPTED',null,null,null)")
        .bind(turn).bind(interrupted).bind(room).bind(finished).bind(topic).bind(&execution).execute(&pool).await.unwrap();
    for (n, role, text, response_sequence) in [
        (2, "input", "Second line", None),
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
        "http://{}/api/voice/conversations",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let list = |token: &str, query: &str| http.get(format!("{url}{query}")).bearer_auth(token);
    body(http.get(&url), StatusCode::UNAUTHORIZED).await;
    body(list(&denied, ""), StatusCode::FORBIDDEN).await;
    let scoped_out = body(
        list(&outsider, &format!("?agent_id={agent}&search=Synthetic")),
        StatusCode::OK,
    )
    .await;
    assert_eq!(scoped_out["total"], 0);
    assert_eq!(scoped_out["summary"]["completed"], 0);
    let filter = format!(
        "?status=COMPLETED&active=false&transport_kind={service_code}&agent_id={agent}&date_from=2030-01-03&date_to=2030-01-03&page_size=1"
    );
    let page = body(list(&owner_token, &filter), StatusCode::OK).await;
    assert_eq!(page["total"], 1);
    assert_eq!(
        page["summary"],
        json!({"active":1,"completed":1,"cancelled":0,"errors":0})
    );
    assert_eq!(page["items"][0]["id"], finished.to_string());
    assert_eq!(page["items"][0]["duration"], 20.0);
    assert_eq!(page["items"][0]["caller_name"], "Synthetic Caller");
    assert_eq!(page["items"][0]["topic_id"], topic.to_string());
    assert_eq!(page["items"][0]["interrupted_count"], 1);
    assert_eq!(page["items"][0]["turns"][0]["id"], interrupted.to_string());
    assert_eq!(
        page["items"][0]["turns"][1]["transcript"],
        "Synthetic first line\nSecond line"
    );
    assert_eq!(
        page["items"][0]["turns"][1]["assistant_response"],
        "Synthetic reply"
    );
    assert!(
        page["items"][0]["turns"][1]
            .get("execution_result")
            .is_none()
    );
    assert_eq!(
        body(
            list(&owner_token, &format!("{filter}&page=2")),
            StatusCode::OK
        )
        .await["items"],
        json!([])
    );
    assert_eq!(
        body(list(&owner_token, &filter), StatusCode::OK).await,
        page
    );
    assert_eq!(
        body(
            list(
                &owner_token,
                &format!("?topic_id={topic}&search=first%20line")
            ),
            StatusCode::OK
        )
        .await["total"],
        1
    );
    assert_eq!(
        body(
            list(&owner_token, "?search=Synthetic%20Caller"),
            StatusCode::OK
        )
        .await["total"],
        2
    );
    body(
        list(&owner_token, "?page_size=501"),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    body(
        list(&outsider, &format!("/{finished}")),
        StatusCode::NOT_FOUND,
    )
    .await;
    body(
        list(&outsider, &format!("/turns/{turn}")),
        StatusCode::NOT_FOUND,
    )
    .await;
    let detail = body(list(&manager, &format!("/{finished}")), StatusCode::OK).await;
    assert_eq!(detail, page["items"][0]);
    let detail = body(
        list(&owner_token, &format!("/turns/{turn}")),
        StatusCode::OK,
    )
    .await;
    assert_eq!(detail["session_id"], finished.to_string());
    assert_eq!(detail["execution_result"], execution);

    dataset::verify(dataset::Fixture {
        pool: &pool,
        http: &http,
        base: &url,
        turn,
        sibling: interrupted,
        room,
        session: finished,
        agent,
        outsider_id,
        owner_token: &owner_token,
        outsider: &outsider,
        manager: &manager,
        denied: &denied,
    })
    .await;
    let detail = body(
        list(&owner_token, &format!("/turns/{turn}")),
        StatusCode::OK,
    )
    .await;

    let replacement = Uuid::new_v4();
    let archived = Uuid::new_v4();
    sqlx::query("INSERT INTO topics(id,title,deleted_at) VALUES($1,'Synthetic replacement',NULL),($2,'Synthetic archive',now())")
        .bind(replacement).bind(archived).execute(&pool).await.unwrap();
    let text_round = Uuid::new_v4();
    sqlx::query("INSERT INTO conversation_rounds(id,room_id) VALUES($1,$2)")
        .bind(text_round)
        .bind(room)
        .execute(&pool)
        .await
        .unwrap();
    let update_url = format!("{url}/turns/{turn}/topic");
    let update = |token: &str, topic: Option<Uuid>| {
        http.put(&update_url)
            .bearer_auth(token)
            .json(&json!({"topic_id":topic}))
    };
    body(
        http.put(&update_url).json(&json!({"topic_id":replacement})),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    body(
        update(&owner_token, Some(replacement)),
        StatusCode::FORBIDDEN,
    )
    .await;
    body(update(&outsider, Some(replacement)), StatusCode::NOT_FOUND).await;
    body(
        update(&outsider, Some(Uuid::new_v4())),
        StatusCode::NOT_FOUND,
    )
    .await;
    body(
        http.put(format!("{url}/turns/{text_round}/topic"))
            .bearer_auth(&manager)
            .json(&json!({"topic_id":replacement})),
        StatusCode::NOT_FOUND,
    )
    .await;
    for unknown in [archived, Uuid::new_v4()] {
        body(
            update(&manager, Some(unknown)),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    assert_eq!(
        body(
            list(&owner_token, &format!("/turns/{turn}")),
            StatusCode::OK
        )
        .await,
        detail
    );

    let amended = body(update(&manager, Some(replacement)), StatusCode::OK).await;
    let mut expected = detail;
    expected["topic_id"] = json!(replacement);
    assert_eq!(amended, expected);
    assert_eq!(
        body(update(&manager, Some(replacement)), StatusCode::OK).await,
        expected
    );
    assert_eq!(
        body(
            list(&owner_token, &format!("/turns/{turn}")),
            StatusCode::OK
        )
        .await,
        expected
    );
    assert_eq!(
        body(
            list(&owner_token, &format!("?topic_id={topic}")),
            StatusCode::OK
        )
        .await["total"],
        0
    );
    assert_eq!(
        body(
            list(&owner_token, &format!("?topic_id={replacement}")),
            StatusCode::OK
        )
        .await["items"][0]["topic_id"],
        json!(replacement)
    );

    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=(SELECT id FROM privileges WHERE code='VOICE_HISTORY_CONTROL')")
        .bind(manager_role).execute(&pool).await.unwrap();
    body(update(&manager, None), StatusCode::FORBIDDEN).await;
    assert_eq!(
        body(
            list(&owner_token, &format!("/turns/{turn}")),
            StatusCode::OK
        )
        .await,
        expected
    );
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='VOICE_HISTORY_CONTROL'")
        .bind(role).execute(&pool).await.unwrap();
    expected["topic_id"] = Value::Null;
    assert_eq!(
        body(update(&owner_token, None), StatusCode::OK).await,
        expected
    );
    let projected = body(list(&owner_token, &format!("/{finished}")), StatusCode::OK).await;
    assert!(projected["topic_id"].is_null());
    assert!(projected["turns"][1]["topic_id"].is_null());
    assert_eq!(
        projected["turns"][1]["transcript"],
        "Synthetic first line\nSecond line"
    );

    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    body(
        list(&owner_token, &format!("/turns/{turn}")),
        StatusCode::FORBIDDEN,
    )
    .await;
    body(
        list(&owner_token, &format!("/turns/{turn}/dataset")),
        StatusCode::FORBIDDEN,
    )
    .await;
    server.abort();
}
