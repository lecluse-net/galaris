use std::sync::{Mutex, atomic::AtomicBool};

use super::{legacy_archive::configure_chat, *};
use axum::{
    extract::Request,
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
};
use reqwest::Url;
use tokio::sync::Notify;

use crate::app::{
    chat::{deep_router, message_router},
    console::BoundConsole,
    llm::rig::provider_transport,
};

pub(super) const FIRST_NOTE: &str = "Authorized synthetic checkout note";
const SECOND_NOTE: &str = "Independent synthetic checkout note";

#[derive(Default)]
struct ProviderGate {
    armed: AtomicBool,
    entered: Notify,
    release: Notify,
}

async fn hold_generation(
    State(gate): State<Arc<ProviderGate>>,
    request: Request,
    next: Next,
) -> Response {
    if request.uri().path().ends_with("/messages") && gate.armed.swap(false, Ordering::AcqRel) {
        gate.entered.notify_one();
        gate.release.notified().await;
    }
    next.run(request).await
}

#[tokio::test]
#[ignore = "requires synchronized PostgreSQL, the OpenSSH fixture, and the pinned Claude Agent executable"]
async fn claude_checkout_with_ssh_receives_only_the_admitted_checkout() {
    let pool = test_pool().await;
    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", upstream_listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let upstream = Router::new()
        .route("/v1/messages", post(model_reply))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":15})) }),
        )
        .with_state(requests.clone());
    let upstream =
        tokio::spawn(async move { axum::serve(upstream_listener, upstream).await.unwrap() });
    let room = Room::create(&pool, &upstream_url).await;
    let token = configure_chat(&pool, &room, &encryption).await;
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id)
                 SELECT a.role_id,p.id FROM public.assignments a JOIN public.privileges p ON p.code='CODE_ACCESS'
                 WHERE a.user_id=$1 AND a.is_default").bind(room.requester).execute(&pool).await.unwrap();
    let (one, two) = checkouts(&pool, &room, &encryption).await;
    let cancellation = CancellationToken::new();
    let workspace = Scratch::new();
    let binary = std::env::var_os("GALARIS_TEST_CLAUDE_CLI").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web = format!("http://{}", listener.local_addr().unwrap());
    let endpoint = format!("{web}/api/chat/rooms/{}/messages", room.id);
    let gate = Arc::new(ProviderGate::default());
    let app = embedded_anthropic::routes()
        .route_layer(middleware::from_fn_with_state(
            gate.clone(),
            hold_generation,
        ))
        .merge(message_router::routes())
        .merge(deep_router::routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: cancellation.clone(),
        });
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let executor = Arc::new(
        ClaudeExecution::configured(pool.clone(), encryption.clone()).with_test_runtime(
            binary.into(),
            workspace.path().to_owned(),
            Url::parse(&format!("{web}/api/llm/anthropic")).unwrap(),
        ),
    );
    let worker = tokio::spawn(claude_queue::serve(
        pool.clone(),
        encryption.clone(),
        executor,
        cancellation.clone(),
    ));
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let send = |client_id, repository: Option<Uuid>, text: &'static str| {
        client
            .post(&endpoint)
            .bearer_auth(&token)
            .json(&json!({
                "client_message_id": client_id, "text": text, "text_format": "composer",
                "displayed_repository_id": repository,
            }))
            .send()
    };

    let first = Uuid::new_v4();
    let first_text = "@deep Question for the first checkout.";
    gate.armed.store(true, Ordering::Release);
    let (first_input, first_session, first_sub) =
        admitted(&pool, send(first, Some(one), first_text).await.unwrap()).await;
    tokio::time::timeout(Duration::from_secs(20), gate.entered.notified())
        .await
        .unwrap();
    assert_eq!(
        admitted(&pool, send(first, Some(one), first_text).await.unwrap())
            .await
            .0,
        first_input
    );
    assert_eq!(
        send(first, Some(two), first_text).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert!(requests.lock().unwrap().is_empty());

    // Only a published answer is a valid fork point. A later input
    // supersedes any turn which still has no answer at the gateway.
    gate.release.notify_one();
    assert_eq!(
        wait_deep_resolution(&pool, first_sub).await,
        ("completed".into(), None)
    );
    gate.armed.store(true, Ordering::Release);
    let (_, held_session, held) = admitted(
        &pool,
        send(Uuid::new_v4(), None, "@deep Pending checkout question.")
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(held_session, first_session);
    tokio::time::timeout(Duration::from_secs(20), gate.entered.notified())
        .await
        .unwrap();
    let (_, resumed_session, resumed_sub) = admitted(
        &pool,
        send(Uuid::new_v4(), None, "@deep Continue the first checkout.")
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(resumed_session, first_session);
    assert_eq!(
        wait_deep_resolution(&pool, resumed_sub).await,
        ("queued".into(), None)
    );
    gate.release.notify_one();
    assert_eq!(
        wait_deep_resolution(&pool, held).await,
        ("interrupted".into(), None)
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT response_message_id IS NULL FROM public.deep_submissions WHERE id=$1"
        )
        .bind(held)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    crate::app::conversation::deep_text_admission::pending_text::promote_ready(
        &pool,
        &InferenceStore::new(pool.clone()),
        Some(&encryption),
    )
    .await
    .unwrap();
    assert_eq!(
        wait_deep_resolution(&pool, resumed_sub).await,
        ("completed".into(), None)
    );

    let (_, second_session, second_sub) = admitted(
        &pool,
        send(
            Uuid::new_v4(),
            Some(two),
            "@deep Question for the second checkout.",
        )
        .await
        .unwrap(),
    )
    .await;
    assert_ne!(first_session, second_session);
    assert_eq!(
        wait_deep_resolution(&pool, second_sub).await,
        ("completed".into(), None)
    );
    let wire = requests.lock().unwrap().clone();
    assert_eq!(wire.len(), 3);
    assert!(wire[0]["system"].to_string().contains(FIRST_NOTE));
    assert!(wire[1]["system"].to_string().contains(FIRST_NOTE));
    assert!(wire[2]["system"].to_string().contains(SECOND_NOTE));
    assert!(!wire[2].to_string().contains(FIRST_NOTE));
    assert!(
        !wire[2]["messages"]
            .to_string()
            .contains("Question for the first checkout")
    );
    assert!(
        wire.iter()
            .all(|body| body["tools"].as_array().is_none_or(Vec::is_empty))
    );

    gate.armed.store(true, Ordering::Release);
    let (_, _, revoked) = admitted(
        &pool,
        send(
            Uuid::new_v4(),
            None,
            "@deep Revoke this turn before dispatch.",
        )
        .await
        .unwrap(),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(20), gate.entered.notified())
        .await
        .unwrap();
    sqlx::query("UPDATE public.code_grants SET mode='read' WHERE workspace_id=$1 AND agent_id=$2")
        .bind(two)
        .bind(room.agent_id)
        .execute(&pool)
        .await
        .unwrap();
    gate.release.notify_one();
    assert_ne!(wait_deep_resolution(&pool, revoked).await.0, "completed");
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT response_message_id IS NOT NULL FROM public.deep_submissions WHERE id=$1"
        )
        .bind(revoked)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    assert_eq!(
        send(Uuid::new_v4(), None, "@deep This must never reach Claude.")
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(requests.lock().unwrap().len(), 3);
    let completed = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.deep_submissions d
        JOIN public.deep_sessions s ON s.id=d.session_id WHERE s.room_id=$1 AND d.state='completed'")
        .bind(room.id).fetch_one(&pool).await.unwrap();
    assert_eq!(completed, 3);

    let fork = |submission| {
        client
            .post(format!(
                "{web}/api/chat/rooms/{}/deep/{submission}/fork",
                room.id
            ))
            .bearer_auth(&token)
            .send()
    };
    assert_eq!(
        fork(second_sub).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let branch = fork(first_sub).await.unwrap();
    assert_eq!(branch.status(), StatusCode::CREATED);
    let branch: Value = branch.json().await.unwrap();
    let branch_room: Uuid = serde_json::from_value(branch["id"].clone()).unwrap();
    assert_ne!(branch_room, room.id);
    let (branch_session, linked_workspace, scope, copies): (Uuid, Uuid, Uuid, i64) = sqlx::query_as(
        "SELECT s.id,l.workspace_id,s.workspace_id,count(d.id)
         FROM public.deep_sessions s JOIN public.code_conversation_links l ON l.room_id=s.room_id
         JOIN public.deep_submissions d ON d.session_id=s.id
         WHERE s.room_id=$1 AND s.workspace_bound AND s.closed_at IS NULL AND l.work_id IS NULL
         GROUP BY s.id,l.workspace_id",
    )
    .bind(branch_room)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_ne!(branch_session, first_session);
    assert_eq!((linked_workspace, scope, copies), (one, one, 1));
    let (_, continued_session, continued) = admitted(
        &pool,
        client
            .post(format!("{web}/api/chat/rooms/{branch_room}/messages"))
            .bearer_auth(&token)
            .json(&json!({"client_message_id":Uuid::new_v4(),"text":"@deep Continue the fork.","text_format":"composer"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(continued_session, branch_session);
    assert_eq!(
        wait_deep_resolution(&pool, continued).await,
        ("completed".into(), None)
    );
    let wire = requests.lock().unwrap().clone();
    assert_eq!(wire.len(), 4);
    assert!(wire[3]["system"].to_string().contains(FIRST_NOTE));
    assert!(!wire[3]["system"].to_string().contains(SECOND_NOTE));
    let branch_history = wire[3]["messages"].to_string();
    assert!(branch_history.contains("Question for the first checkout"));
    assert!(branch_history.contains("Continue the fork"));
    assert!(!branch_history.contains("Pending checkout question"));
    assert!(!branch_history.contains("Continue the first checkout"));
    assert!(!branch_history.contains("Question for the second checkout"));

    cancellation.cancel();
    worker.await.unwrap();
    sqlx::query("UPDATE public.llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(room.provider_id)
        .execute(&pool)
        .await
        .unwrap();
    server.abort();
    upstream.abort();
}

async fn admitted(pool: &PgPool, response: reqwest::Response) -> (Uuid, Uuid, Uuid) {
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    assert!(status.is_success(), "{status} {body}");
    let input: Uuid = serde_json::from_value(body["id"].clone()).unwrap();
    let (session, submission) =
        sqlx::query_as("SELECT session_id,id FROM public.deep_submissions WHERE message_id=$1")
            .bind(input)
            .fetch_one(pool)
            .await
            .unwrap();
    (input, session, submission)
}

pub(super) async fn checkouts(pool: &PgPool, room: &Room, encryption: &Encryption) -> (Uuid, Uuid) {
    let fixture = PathBuf::from(std::env::var_os("GALARIS_TEST_SFTP_FIXTURE").unwrap());
    let read = |file| fs::read_to_string(fixture.join(file)).unwrap();
    let schema = json!({"params": {
        "host": {"type":"string"}, "port": {"type":"integer"}, "username": {"type":"string"},
        "private_key": {"type":"password"}, "private_key_passphrase": {"type":"password"},
        "known_host_key": {"type":"string"},
    }});
    let mut db = pool.begin().await.unwrap();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema) VALUES('console','Console','Synthetic',$1)
         ON CONFLICT(code) DO UPDATE SET connection_schema=EXCLUDED.connection_schema,global_params=NULL RETURNING id",
    ).bind(schema).fetch_one(&mut *db).await.unwrap();
    let connection: i32 = sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,true) RETURNING id")
        .bind(service).bind(room.agent_id).fetch_one(&mut *db).await.unwrap();
    for (name, value) in [
        ("host", "127.0.0.1".into()),
        ("port", read("port").trim().into()),
        ("username", "fixture-code".into()),
        ("private_key", encryption.encrypt(&read("client"))),
        (
            "private_key_passphrase",
            encryption.encrypt("synthetic-secret"),
        ),
        ("known_host_key", read("server.pub")),
    ] {
        sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,$2,$3)")
            .bind(connection).bind(name).bind(value).execute(&mut *db).await.unwrap();
    }
    let bound = BoundConsole::resolve(&mut db, connection, room.agent_id, encryption)
        .await
        .unwrap();
    let mut ids = Vec::new();
    for (repo, identity) in [
        ("code-repo", "code-identities"),
        ("other-repo", "other-identities"),
    ] {
        let root = read(repo);
        let root = root.trim();
        let home = Path::new(root).parent().unwrap().to_str().unwrap();
        let metadata = format!("{root}/.git");
        let identities = read(identity);
        let (fingerprint, generation) =
            bound.fixture_registration(root, &[&metadata], &identities.lines().collect::<Vec<_>>());
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO public.code_workspaces(id,connection_id,agent_id,owner_user_id,label,root,home,git_paths,generation,connection_fingerprint)
            VALUES($1,$2,$3,$4,'Synthetic checkout',$5,$6,$7,$8,$9)")
            .bind(id).bind(connection).bind(room.agent_id).bind(room.requester).bind(root).bind(home)
            .bind(json!([metadata])).bind(generation).bind(fingerprint).execute(&mut *db).await.unwrap();
        sqlx::query(
            "INSERT INTO public.code_conversation_links(id,workspace_id,room_id) VALUES($1,$2,$3)",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(room.id)
        .execute(&mut *db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO public.code_grants(id,workspace_id,user_id,agent_id,mode) VALUES
            ($1,$3,$4,NULL,'edit'),($2,$3,NULL,$5,'edit')",
        )
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(room.requester)
        .bind(room.agent_id)
        .execute(&mut *db)
        .await
        .unwrap();
        ids.push(id);
    }
    db.commit().await.unwrap();
    (ids[0], ids[1])
}

async fn model_reply(
    State(requests): State<Arc<Mutex<Vec<Value>>>>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let id = {
        let mut requests = requests.lock().unwrap();
        requests.push(body);
        format!("msg_checkout_{}", requests.len())
    };
    let events = [
        json!({"type":"message_start","message":{"type":"message","id":id,"role":"assistant","model":"fixture-model","content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":15,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Synthetic checkout response."}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":5}}),
        json!({"type":"message_stop"}),
    ];
    (
        [("content-type", "text/event-stream")],
        events
            .iter()
            .map(|event| {
                format!(
                    "event: {}\ndata: {event}\n\n",
                    event["type"].as_str().unwrap()
                )
            })
            .collect::<String>(),
    )
}
