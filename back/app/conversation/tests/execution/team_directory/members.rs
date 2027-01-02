use std::sync::Mutex;

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    middleware::{self, Next},
    response::Response,
};
use reqwest::Url;
use sha2::{Digest, Sha256};

use super::*;
use crate::app::{
    conversation::deep_text_admission, conversation::execution_port::checkpoint::Checkpoint,
    messenger::native_input::lock_target,
};

#[path = "members/missing.rs"]
mod missing;

const MEMBERS: &str = "mcp__galaris__team_members";
const LIST_CALL: &str = "toolu_synthetic_list_then_members";
const MEMBERS_CALL: &str = "toolu_synthetic_members";
const DENIED_CALL: &str = "toolu_synthetic_disabled_members";
const PRIVATE_EMAIL: &str = "synthetic-members-private";
const HUMAN_NAME: &str = "Alpha personne synthétique";
const FIRST_ANSWER: &str = "Voici le premier membre de l’équipe synthétique.";
const NEXT_PROMPT: &str = "Rappelle le résultat précédent.";
const REPLAY_ANSWER: &str = "Le résultat précédent reste disponible.";

struct Probe {
    search: String,
    team_id: i32,
    delete_team_before_members: Option<PgPool>,
    requests: Mutex<Vec<Value>>,
    gateway: Mutex<Vec<Value>>,
}

fn tool_result<'a>(request: &'a Value, call: &str) -> Option<&'a Value> {
    request["messages"]
        .as_array()?
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .find(|block| {
            block["type"] == "tool_result"
                && block["tool_use_id"] == call
                && block["is_error"] != true
        })
}

fn result_text<'a>(request: &'a Value, call: &str) -> Option<&'a str> {
    let result = tool_result(request, call)?;
    result["content"]
        .as_str()
        .or_else(|| result["content"][0]["text"].as_str())
}

async fn observe_gateway(
    State(probe): State<Arc<Probe>>,
    request: Request,
    next: Next,
) -> Response {
    if request.method() != "POST" || !request.uri().path().ends_with("/v1/messages") {
        return next.run(request).await;
    }
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, 1024 * 1024).await.unwrap();
    let wire: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    let shapes: Vec<Value> = wire["messages"].as_array().into_iter().flatten()
        .filter_map(|message| message["content"].as_array()).flatten()
        .filter_map(|block| match block["type"].as_str()? {
            "tool_use" => Some(json!({"type":"tool_use","name":block["name"],"id":block["id"],
                "argument_keys":block["input"].as_object().into_iter().flat_map(|args| args.keys()).collect::<Vec<_>>(),
            })),
            "tool_result" => {
                let part = |value: &Value| {
                    let text = value.as_str().or_else(|| value["text"].as_str());
                    json!({"type":value["type"],"chars":text.map(|text| text.chars().count()),
                        "sha256":text.map(|text| hex::encode(Sha256::digest(text.as_bytes())))})
                };
                let parts = block["content"].as_array().map(|parts| parts.iter().map(part).collect::<Vec<_>>())
                    .unwrap_or_else(|| vec![part(&block["content"])]);
                Some(json!({"type":"tool_result","id":block["tool_use_id"],"is_error":block["is_error"],"parts":parts}))
            }
            _ => None,
        }).collect();
    let response = next
        .run(Request::from_parts(parts, Body::from(bytes)))
        .await;
    let status = response.status();
    let (response, error) = if status.is_success() {
        (response, None)
    } else {
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 1024 * 1024).await.unwrap();
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let error = parsed["error"]["type"].as_str().map(str::to_owned);
        (Response::from_parts(parts, Body::from(bytes)), error)
    };
    probe
        .gateway
        .lock()
        .unwrap()
        .push(json!({"status":status.as_u16(),"error":error,"blocks":shapes}));
    response
}

async fn provider(
    State(probe): State<Arc<Probe>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let (index, discovered_team) = {
        let mut requests = probe.requests.lock().unwrap();
        let index = requests.len();
        let discovered_team = result_text(&request, LIST_CALL)
            .and_then(|output| serde_json::from_str::<Value>(output).ok())
            .and_then(|page| page["items"][0]["id"].as_i64());
        requests.push(request);
        (index, discovered_team)
    };
    let (tool, answer) = match index {
        0 => (
            Some((
                LIST_CALL,
                WIRE_NAME,
                json!({"search":probe.search,"limit":1}),
            )),
            "",
        ),
        1 => {
            let team = discovered_team.expect("the provider first receives a team from List");
            assert_eq!(team, i64::from(probe.team_id));
            if let Some(pool) = &probe.delete_team_before_members {
                let retired = sqlx::query(
                    "UPDATE public.agent_groups SET deleted_at=clock_timestamp()
                     WHERE id=$1 AND deleted_at IS NULL",
                )
                .bind(probe.team_id)
                .execute(pool)
                .await
                .unwrap();
                assert_eq!(retired.rows_affected(), 1);
            }
            (
                Some((
                    MEMBERS_CALL,
                    MEMBERS,
                    json!({"team_id":team,"kind":"user","limit":1}),
                )),
                "",
            )
        }
        2 if probe.delete_team_before_members.is_some() => (None, missing::ANSWER),
        2 => (None, FIRST_ANSWER),
        3 => (None, REPLAY_ANSWER),
        _ => (
            Some((
                DENIED_CALL,
                MEMBERS,
                json!({"team_id":probe.team_id,"limit":1}),
            )),
            "",
        ),
    };
    if let Some((id, name, args)) = tool {
        directory_sse(
            index,
            json!({"type":"tool_use","id":id,"name":name,"input":{}}),
            json!({"type":"input_json_delta","partial_json":args.to_string()}),
            "tool_use",
        )
    } else {
        directory_sse(
            index,
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":answer}),
            "end_turn",
        )
    }
}

enum Scenario {
    EnabledThenDisabled,
    TeamDisappears,
    MixedTeamDisappears,
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_reads_allowed_members_and_rejects_disabled_members() {
    exercise_directory(Scenario::EnabledThenDisabled).await;
}

async fn exercise_directory(scenario: Scenario) {
    let pool = test_pool().await;
    let root = Scratch::new();
    let binary = PathBuf::from(
        std::env::var_os("GALARIS_TEST_CLAUDE_CLI").expect("set the bundled CLI path"),
    );
    let encryption = Arc::new(
        Encryption::from_master_key(
            Some("synthetic master key for members qualification"),
            false,
        )
        .unwrap(),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let room = Room::create(&pool, &upstream_url).await;
    let directory = seed_connection(&pool, &room).await;
    if matches!(scenario, Scenario::MixedTeamDisappears) {
        sqlx::query("DELETE FROM agent_skills WHERE agent_id=$1 AND NOT active")
            .bind(room.agent_id)
            .execute(&pool)
            .await
            .unwrap();
    }
    if matches!(
        scenario,
        Scenario::TeamDisappears | Scenario::MixedTeamDisappears
    ) {
        sqlx::query(
            "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
             VALUES ($1,'agent_list',false,'disabled')",
        )
        .bind(directory)
        .execute(&pool)
        .await
        .unwrap();
    }
    let search = Uuid::new_v4().simple().to_string();
    let team_name = format!("Équipe synthétique {search}");
    let (team_id, human) = seed_roster(&pool, &room, &team_name, &search).await;
    let provider_id = room.provider_id;
    sqlx::query("UPDATE llm_providers SET catalog_code='anthropic-api', api_key=$2 WHERE id=$1")
        .bind(provider_id)
        .bind(encryption.encrypt("synthetic-members-credential"))
        .execute(&pool)
        .await
        .unwrap();
    let probe = Arc::new(Probe {
        search,
        team_id,
        delete_team_before_members: matches!(
            scenario,
            Scenario::TeamDisappears | Scenario::MixedTeamDisappears
        )
        .then(|| pool.clone()),
        requests: Mutex::new(Vec::new()),
        gateway: Mutex::new(Vec::new()),
    });
    let router = Router::new()
        .route("/v1/messages", post(provider))
        .route(
            "/v1/messages/count_tokens",
            post(|| async { Json(json!({"input_tokens":11})) }),
        )
        .with_state(probe.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let cancellation = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_url = Url::parse(&format!(
        "http://{}/api/llm/anthropic",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let gateway = embedded_anthropic::routes()
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: cancellation.clone(),
        })
        .layer(middleware::from_fn_with_state(
            probe.clone(),
            observe_gateway,
        ));
    let gateway = tokio::spawn(async move {
        axum::serve(
            listener,
            gateway.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let execution = Arc::new(
        ClaudeExecution::configured(pool.clone(), encryption.clone()).with_test_runtime(
            binary,
            root.path().to_owned(),
            gateway_url,
        ),
    );
    let worker = tokio::spawn(claude_queue::serve(
        pool.clone(),
        encryption.clone(),
        execution,
        cancellation.clone(),
    ));
    let tested = AssertUnwindSafe(async {
        match scenario {
            Scenario::EnabledThenDisabled => {
                qualify(&pool, &room, &encryption, &probe, human, directory).await
            }
            Scenario::TeamDisappears | Scenario::MixedTeamDisappears => {
                missing::qualify(
                    &pool,
                    &room,
                    &encryption,
                    &probe,
                    matches!(scenario, Scenario::MixedTeamDisappears),
                )
                .await
            }
        }
    })
    .catch_unwind()
    .await;
    cancellation.cancel();
    let stopped = tokio::time::timeout(Duration::from_secs(8), worker).await;
    gateway.abort();
    upstream.abort();
    sqlx::query("UPDATE llm_providers SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(provider_id)
        .execute(&pool)
        .await
        .unwrap();
    if let Err(failure) = tested {
        resume_unwind(failure);
    }
    stopped.expect("Claude queue did not shut down").unwrap();
}

pub(super) async fn seed_connection(pool: &PgPool, room: &Room) -> i32 {
    sqlx::query(
        "INSERT INTO public.services (code,label,description,connection_schema)
                 VALUES ('agent','Agent','','{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.agents SET agent_driver='claude_embedded' WHERE id=$1")
        .bind(room.agent_id)
        .execute(pool)
        .await
        .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='agent' RETURNING id",
    )
    .bind(room.agent_id)
    .fetch_one(pool)
    .await
    .unwrap();
    directory_only(pool, connection).await;
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
                 VALUES ($1,'team_list',true,'enabled'),($1,'team_members',true,'enabled')",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
    connection
}

async fn seed_roster(pool: &PgPool, room: &Room, team_name: &str, marker: &str) -> (i32, i32) {
    let team: i32 =
        sqlx::query_scalar("INSERT INTO public.agent_groups(name) VALUES($1) RETURNING id")
            .bind(team_name)
            .fetch_one(pool)
            .await
            .unwrap();
    let human: i32 = sqlx::query_scalar(
        "WITH users AS (
           INSERT INTO public.users (email,hashed_password,display_name,is_active)
           VALUES ($1,'fixture',$2,true),($3,'fixture','Zulu personne synthétique',true),
                  ($4,'fixture','0 personne inactive',false) RETURNING id,display_name
         ), membership AS (INSERT INTO public.team_users(team_id,user_id) SELECT $5,id FROM users)
         SELECT id FROM users WHERE display_name=$2",
    )
    .bind(format!("{PRIVATE_EMAIL}-{marker}@example.invalid"))
    .bind(HUMAN_NAME)
    .bind(format!("second-{marker}@example.invalid"))
    .bind(format!("inactive-{marker}@example.invalid"))
    .bind(team)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2)")
        .bind(team)
        .bind(room.agent_id)
        .execute(pool)
        .await
        .unwrap();
    (team, human)
}

async fn enqueue(
    pool: &PgPool,
    store: &InferenceStore,
    room: &Room,
    encryption: &Encryption,
    mut claim: DeepClaim,
    prompt: &str,
) -> DeepClaim {
    claim.request_limit = Some(3);
    sqlx::query("UPDATE public.deep_submissions SET inference_admission=inference_admission || $2 WHERE id=$1")
        .bind(claim.submission_id).bind(json!({"request_limit":3,"tool_call_limit":2,"tool_calls_used":0}))
        .execute(pool).await.unwrap();
    let mut request = room.request(claim.origin(), claim.submission_id, "conversation.deep");
    request.prompt = prompt.into();
    request.deadline_seconds = Some(30.0);
    sqlx::query("UPDATE public.deep_sessions SET target=$2 WHERE id=$1")
        .bind(claim.session_id)
        .bind(deep_text_admission::native_target(
            room.agent_id,
            claim.driver.code(),
        ))
        .execute(pool)
        .await
        .unwrap();
    queue_deep_fixture(pool, store, encryption, claim.clone(), &request).await;
    claim
}

async fn qualify(
    pool: &PgPool,
    room: &Room,
    encryption: &Encryption,
    probe: &Probe,
    human: i32,
    directory: i32,
) {
    let store = InferenceStore::new(pool.clone());
    let (first, anchor) = room.deep(pool, DeepDriver::ClaudeEmbedded).await;
    let first = enqueue(
        pool,
        &store,
        room,
        encryption,
        first,
        "Trouve une équipe et son premier membre.",
    )
    .await;
    assert_reply(pool, &store, &first, anchor, FIRST_ANSWER, (3, 2), probe).await;
    let (checkpoint, uses) = evidence(pool, &first).await;
    assert_eq!(uses, 2);
    let sealed = checkpoint.expect("the two successful directory calls must have durable receipts");
    let effects = Checkpoint::read_encrypted(
        &sealed,
        encryption,
        first.driver.code(),
        &first.submission_id.to_string(),
    )
    .unwrap()
    .into_value()["data"]["effects"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(effects.len(), 2);
    for (name, id) in [("team_list", LIST_CALL), ("team_members", MEMBERS_CALL)] {
        assert!(effects.iter().any(|effect| effect["tool_name"] == name
            && effect["tool_call_id"] == id
            && effect["status"] == "completed"));
    }

    let history: Option<String> =
        sqlx::query_scalar("SELECT native_history FROM public.deep_sessions WHERE id=$1")
            .bind(first.session_id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(
        history.is_none(),
        "a Members receipt must not enter future Claude history"
    );
    let (next, anchor) = enqueue_canonical_followup(pool, &store, room, encryption, &first).await;
    assert_reply(pool, &store, &next, anchor, REPLAY_ANSWER, (1, 0), probe).await;
    assert_eq!(evidence(pool, &next).await, (None, 0));
    assert_eq!(evidence(pool, &first).await, (Some(sealed), 2));

    sqlx::query(
        "UPDATE public.connection_function_state SET state='disabled',enabled=false
                 WHERE connection_id=$1 AND function_name='team_members'",
    )
    .bind(directory)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.deep_sessions SET closed_at=clock_timestamp() WHERE id=$1")
        .bind(first.session_id)
        .execute(pool)
        .await
        .unwrap();
    let (denied, _) = room.deep(pool, DeepDriver::ClaudeEmbedded).await;
    let denied = enqueue(
        pool,
        &store,
        room,
        encryption,
        denied,
        "Tentative synthétique en dehors des outils proposés.",
    )
    .await;
    assert_eq!(
        wait_deep_resolution(pool, denied.submission_id).await,
        ("failed".into(), None)
    );
    let failed = store.read(denied.lease_token).await.unwrap();
    assert_eq!(failed.status, InferenceState::Failed);
    assert_eq!(
        failed.attempts[0].result.as_ref().unwrap()["usage"]["tool_calls"],
        0
    );
    assert_eq!(evidence(pool, &denied).await, (None, 0));
    let (reply, calls): (Option<Uuid>, i64) = sqlx::query_as(
        "SELECT response_message_id,(SELECT count(*) FROM public.llm_calls WHERE deep_submission_id=$1)
         FROM public.deep_submissions WHERE id=$1",
    ).bind(denied.submission_id).fetch_one(pool).await.unwrap();
    assert_eq!((reply, calls), (None, 1));

    assert_wire(probe, human);
}

async fn enqueue_canonical_followup(
    pool: &PgPool,
    store: &InferenceStore,
    room: &Room,
    encryption: &Encryption,
    previous: &DeepClaim,
) -> (DeepClaim, Uuid) {
    let anchor = room.inbound(pool).await;
    let mut db = pool.begin().await.unwrap();
    let target = lock_target(&mut db, room.id, room.requester)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE public.messenger_messages SET text=$2 WHERE id=$1")
        .bind(anchor)
        .bind(NEXT_PROMPT)
        .execute(&mut *db)
        .await
        .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles (code,label,text_standard_llm_id,created_at,updated_at)
         VALUES($1,'Fixture',$2,now(),now()) RETURNING id",
    )
    .bind(format!("members-next-{}", room.id))
    .bind(room.model_id)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    sqlx::query("UPDATE public.agents SET profile_id=$2 WHERE id=$1")
        .bind(room.agent_id)
        .bind(profile)
        .execute(&mut *db)
        .await
        .unwrap();
    let inference = deep_text_admission::admit(
        &mut db,
        store,
        &target,
        crate::app::conversation::text_admission::Turn {
            message_id: anchor,
            text: NEXT_PROMPT,
            reply: None,
            language: "fr",
            image_uri: None,
        },
        Some(encryption),
    )
    .await
    .unwrap();
    let (submission, session): (Uuid, Uuid) =
        sqlx::query_as("SELECT id,session_id FROM public.deep_submissions WHERE message_id=$1")
            .bind(anchor)
            .fetch_one(&mut *db)
            .await
            .unwrap();
    assert_eq!(session, previous.session_id);
    db.commit().await.unwrap();
    let mut next = previous.clone();
    next.submission_id = submission;
    next.lease_token = inference;
    (next, anchor)
}

async fn evidence(pool: &PgPool, claim: &DeepClaim) -> (Option<String>, i64) {
    sqlx::query_as(
        "SELECT encrypted_checkpoint,(inference_admission->>'tool_calls_used')::bigint
                    FROM public.deep_submissions WHERE id=$1",
    )
    .bind(claim.submission_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn assert_reply(
    pool: &PgPool,
    store: &InferenceStore,
    claim: &DeepClaim,
    anchor: Uuid,
    answer: &str,
    expected_usage: (i64, u64),
    probe: &Probe,
) {
    let (model_calls, tool_calls) = expected_usage;
    let resolution = wait_deep_resolution(pool, claim.submission_id).await;
    let logical = store.read(claim.lease_token).await.unwrap();
    let result = logical.attempts[0].result.as_ref();
    if resolution != ("completed".into(), None) {
        let physical: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT status,finish_reason,error FROM public.llm_calls
             WHERE deep_session_id=$1 AND deep_submission_id=$2 ORDER BY started_at,id",
        )
        .bind(claim.session_id)
        .bind(claim.submission_id)
        .fetch_all(pool)
        .await
        .unwrap();
        let uses = evidence(pool, claim).await.1;
        let requests = probe.requests.lock().unwrap();
        let advertised: Vec<Vec<&str>> = requests
            .iter()
            .map(|request| {
                request["tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|tool| tool["name"].as_str())
                    .collect()
            })
            .collect();
        let gateway = probe.gateway.lock().unwrap();
        panic!(
            "expected reply {answer:?}: {resolution:?}, logical={:?}, committed_tools={uses}, \
            generations={}, advertised={advertised:?}, physical={physical:?}, gateway={gateway:?}",
            result.and_then(|result| result["metadata"]["error"].as_str()),
            requests.len()
        );
    }
    let result = result.unwrap();
    assert_eq!(logical.status, InferenceState::Completed);
    assert_eq!(result["usage"]["requests"], model_calls);
    assert_eq!(result["usage"]["tool_calls"], tool_calls);
    let reply: (String, String, i64) = sqlx::query_as(
        "SELECT m.reply_to,m.text,(SELECT count(*) FROM public.llm_calls c
            WHERE c.deep_session_id=$2 AND c.deep_submission_id=$1 AND c.status='completed')
         FROM public.deep_submissions d JOIN public.messenger_messages m ON m.id=d.response_message_id WHERE d.id=$1",
    ).bind(claim.submission_id).bind(claim.session_id).fetch_one(pool).await.unwrap();
    assert_eq!(reply, (anchor.to_string(), answer.to_owned(), model_calls));
}

fn assert_wire(probe: &Probe, human: i32) {
    let requests = probe.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    let agents = team_directory::DirectoryRead::Agents.wire_name();
    assert_tools(&requests[0], &[WIRE_NAME, MEMBERS, agents]);
    assert_tools(&requests[4], &[WIRE_NAME, agents]);
    let listing = result_text(&requests[1], LIST_CALL).expect("initial team_list provider receipt");
    let listing_json: Value = serde_json::from_str(listing).unwrap();
    assert_eq!(listing_json["items"][0]["id"], probe.team_id);
    let roster = result_text(&requests[2], MEMBERS_CALL).expect("team_members provider receipt");
    let roster_block = tool_result(&requests[2], MEMBERS_CALL).unwrap();
    assert!(
        matches!(&roster_block["content"], Value::String(text) if text == roster)
            || roster_block["content"] == json!([{"type":"text","text":roster}]),
        "the provider may receive only the verified roster receipt"
    );
    assert!(!roster.contains("email") && !roster.contains(PRIVATE_EMAIL));
    let roster_json: Value = serde_json::from_str(roster).unwrap();
    assert_eq!(roster_json["team"]["id"], probe.team_id);
    assert_eq!(roster_json["limit"], 1);
    assert_eq!(roster_json["count"], 1);
    assert_eq!(roster_json["next_offset"], 1);
    assert_eq!(roster_json["has_more"], true);
    assert_eq!(
        roster_json["items"],
        json!([{"kind":"user","id":human,"agent_id":null,
        "name":HUMAN_NAME,"code":null,"job_title":null,"resource_uri":null}])
    );
    let next_dialogue = requests[3]["messages"].to_string();
    assert!(next_dialogue.contains(FIRST_ANSWER) && next_dialogue.contains(NEXT_PROMPT));
    assert!(!next_dialogue.contains("tool_use") && !next_dialogue.contains("tool_result"));
    assert!(!next_dialogue.contains(HUMAN_NAME) && !next_dialogue.contains(PRIVATE_EMAIL));
    assert!(result_text(&requests[4], MEMBERS_CALL).is_none());
}

fn assert_tools(request: &Value, expected: &[&str]) {
    let tools = request["tools"]
        .as_array()
        .expect("Claude advertised the exact allowlist");
    assert_eq!(tools.len(), expected.len());
    for name in expected {
        let tool = tools.iter().find(|tool| tool["name"] == *name).expect(name);
        let schema = team_directory::DirectoryRead::from_wire_name(name)
            .unwrap()
            .schema();
        assert_eq!(tool["input_schema"], schema);
    }
}
