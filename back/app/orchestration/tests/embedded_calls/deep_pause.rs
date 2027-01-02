use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{EmbeddedOrigin, WIRE_MODEL};

#[path = "deep_pause/ask.rs"]
mod ask;
use crate::{
    app::{
        conversation::{
            deep_tools::DeepTeamDirectory,
            inference::{DeepClaim, DeepDriver},
        },
        orchestration::checkpoint::Checkpoint,
        messenger::{
            native_input::{self, TextInput},
            native_room,
        },
        services::team_directory,
        orchestration::work::inference::WorkClaim,
    },
    core::crypto::Encryption,
};
pub(super) use ask::qualify_ask;

const TOOL_CALL: &str = "toolu_synthetic_paused_directory";

pub(super) async fn qualify(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    encryption: &Arc<Encryption>,
    requester: i32,
    work: &WorkClaim,
    generation_requests: &AtomicUsize,
    count_requests: &AtomicUsize,
) {
    let fixture = Fixture::create(pool, requester, work).await;
    let mut claim = fixture.claim.clone();
    let (token, binding) = mint(pool, encryption, &claim).await;
    let arguments = json!({"search":claim.submission_id.to_string(),"limit":1});
    let team_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups(name,description) VALUES($1,'Synthetic directory') RETURNING id",
    )
    .bind(claim.submission_id.to_string())
    .fetch_one(pool)
    .await
    .unwrap();
    let directory =
        DeepTeamDirectory::new(pool.clone(), Arc::clone(encryption), claim.clone(), binding);
    let outcome = directory
        .execute(TOOL_CALL, arguments.as_object().unwrap().clone())
        .await
        .unwrap();
    assert!(outcome.succeeded());
    let content = outcome.content();
    assert_eq!(serde_json::from_str::<Value>(content).unwrap()["items"][0]["id"], team_id);
    let followup = json!({
        "model": WIRE_MODEL, "stream": true, "max_tokens": 64,
        "tools":[{"name":team_directory::WIRE_NAME,"input_schema":team_directory::input_schema()}],
        "messages":[
            {"role":"user","content":"Synthetic question"},
            {"role":"assistant","content":[
                {"type":"tool_use","id":TOOL_CALL,"name":team_directory::WIRE_NAME,"input":arguments}
            ]},
            {"role":"user","content":[
                {"type":"tool_result","tool_use_id":TOOL_CALL,"content":[{"type":"text","text":content}]}
            ]}
        ]
    });

    let generations = generation_requests.load(Ordering::SeqCst);
    let counts = count_requests.load(Ordering::SeqCst);
    let calls = fixture.physical_calls(pool).await;
    assert_eq!(calls, 0);
    let mut media = followup.clone();
    media["messages"][2]["content"][0]["content"] = json!([
        {"type":"text","text":content},
        {"type":"image","source":{"type":"base64","media_type":"image/png","data":"c3ludGhldGlj"}},
    ]);
    for endpoint in ["messages", "messages/count_tokens"] {
        assert_eq!(
            post(client, base, endpoint, &token, &media)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN,
        );
    }
    assert_eq!(count_requests.load(Ordering::SeqCst), counts);
    assert_eq!(generation_requests.load(Ordering::SeqCst), generations);
    assert_eq!(fixture.physical_calls(pool).await, calls);
    assert_active(client, base, &token, &followup).await;
    assert_eq!(count_requests.load(Ordering::SeqCst), counts + 1);
    assert_eq!(fixture.physical_calls(pool).await, calls);

    // Neither edited text nor a genuine receipt for a withdrawn team can
    // reach the provider, even within the same still-authorized turn.
    let mut altered = followup.clone();
    altered["messages"][2]["content"][0]["content"][0]["text"] = json!("Edited receipt");
    for endpoint in ["messages/count_tokens", "messages"] {
        assert_eq!(
            post(client, base, endpoint, &token, &altered).send().await.unwrap().status(),
            StatusCode::FORBIDDEN,
        );
    }
    sqlx::query("UPDATE public.agent_groups SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(team_id).execute(pool).await.unwrap();
    // The local journal retains its historical proof without another read.
    // Reusing it for a provider request still requires current visibility.
    assert_eq!(
        directory.execute(TOOL_CALL, arguments.as_object().unwrap().clone()).await.unwrap(),
        outcome,
    );
    for endpoint in ["messages/count_tokens", "messages"] {
        assert_eq!(
            post(client, base, endpoint, &token, &followup).send().await.unwrap().status(),
            StatusCode::FORBIDDEN,
        );
    }
    assert_eq!(count_requests.load(Ordering::SeqCst), counts + 1);
    assert_eq!(generation_requests.load(Ordering::SeqCst), generations);
    assert_eq!(fixture.physical_calls(pool).await, calls);
    sqlx::query("UPDATE public.agent_groups SET deleted_at=NULL WHERE id=$1")
        .bind(team_id).execute(pool).await.unwrap();

    // Keep the row running and keep its live lease. Only the authenticated
    // checkpoint status changes, leaving the same durable tool receipt.
    let running: String =
        sqlx::query_scalar("SELECT encrypted_checkpoint FROM public.deep_submissions WHERE id=$1")
            .bind(claim.submission_id)
            .fetch_one(pool)
            .await
            .unwrap();
    let run = claim.submission_id.to_string();
    let mut waiting = Checkpoint::read_encrypted(&running, encryption, claim.driver.code(), &run)
        .unwrap()
        .into_value();
    assert_eq!(waiting["status"], "running");
    waiting["status"] = json!("waiting_for_authorization");
    let waiting = encryption.encrypt(&waiting.to_string());
    assert_eq!(
        Checkpoint::status_from_encrypted(&waiting, encryption, claim.driver.code(), &run).unwrap(),
        "waiting_for_authorization"
    );
    assert_eq!(
        sqlx::query(
            "UPDATE public.deep_submissions SET encrypted_checkpoint=$2
             WHERE id=$1 AND state='running' AND lease_token=$3 AND lease_until > clock_timestamp()",
        ).bind(claim.submission_id).bind(waiting).bind(claim.lease_token)
         .execute(pool).await.unwrap().rows_affected(),
        1,
    );
    assert_denied(client, base, &token, &followup).await;
    assert_eq!(count_requests.load(Ordering::SeqCst), counts + 1);
    assert_eq!(generation_requests.load(Ordering::SeqCst), generations);
    assert_eq!(fixture.physical_calls(pool).await, calls);

    // The durable waiting state also fences a credential while the same
    // lease and its otherwise active checkpoint are still present.
    assert_eq!(
        sqlx::query(
            "UPDATE public.deep_submissions SET state='waiting_approval', encrypted_checkpoint=$2
             WHERE id=$1 AND lease_token=$3",
        )
        .bind(claim.submission_id)
        .bind(running)
        .bind(claim.lease_token)
        .execute(pool)
        .await
        .unwrap()
        .rows_affected(),
        1,
    );
    assert_denied(client, base, &token, &followup).await;
    assert_eq!(count_requests.load(Ordering::SeqCst), counts + 1);
    assert_eq!(generation_requests.load(Ordering::SeqCst), generations);
    assert_eq!(fixture.physical_calls(pool).await, calls);

    // Model a new claim directly in the fixture. The test only qualifies
    // credential fencing and leaves approval orchestration to its owner.
    claim.lease_token = Uuid::new_v4();
    assert_eq!(
        sqlx::query(
            "UPDATE public.deep_submissions
             SET state='running', lease_token=$2, lease_until=clock_timestamp()+interval '10 minutes',
                 inference_admission=jsonb_set(inference_admission, '{claim}', to_jsonb($2::uuid))
             WHERE id=$1 AND state='waiting_approval'",
        ).bind(claim.submission_id).bind(claim.lease_token)
         .execute(pool).await.unwrap().rows_affected(),
        1,
    );
    assert_denied(client, base, &token, &followup).await;
    let (renewed, _) = mint(pool, encryption, &claim).await;
    assert_active(client, base, &renewed, &followup).await;
    assert_eq!(count_requests.load(Ordering::SeqCst), counts + 2);
    assert_eq!(generation_requests.load(Ordering::SeqCst), generations);
    assert_eq!(fixture.physical_calls(pool).await, calls);
    fixture.remove(pool).await;
    sqlx::query("DELETE FROM public.agent_groups WHERE id=$1")
        .bind(team_id).execute(pool).await.unwrap();
}

async fn mint(
    pool: &PgPool,
    encryption: &Encryption,
    claim: &DeepClaim,
) -> (String, team_directory::Binding) {
    let mut db = pool.begin().await.unwrap();
    let (token, binding) = EmbeddedOrigin::from_deep(claim, Some(WIRE_MODEL.into()))
        .mint_with_team_directory(&mut db, encryption)
        .await
        .unwrap();
    db.commit().await.unwrap();
    (
        token,
        binding.expect("the live Deep credential must carry its directory binding").into(),
    )
}

fn models(client: &reqwest::Client, base: &str, token: &str) -> reqwest::RequestBuilder {
    client
        .get(format!("{base}/models"))
        .timeout(Duration::from_secs(8))
        .header("x-api-key", token)
}

fn post(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    token: &str,
    body: &Value,
) -> reqwest::RequestBuilder {
    client
        .post(format!("{base}/{path}"))
        .timeout(Duration::from_secs(8))
        .header("x-api-key", token)
        .header("content-type", "application/json")
        .body(body.to_string())
}

async fn assert_active(client: &reqwest::Client, base: &str, token: &str, body: &Value) {
    let response = models(client, base, token).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let discovered: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(discovered["first_id"], WIRE_MODEL);
    let response = post(client, base, "messages/count_tokens", token, body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let counts: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(counts, json!({"input_tokens":113}));
}

async fn assert_denied(client: &reqwest::Client, base: &str, token: &str, body: &Value) {
    let mut plain = body.clone();
    plain.as_object_mut().unwrap().remove("tools");
    plain["messages"] = json!([{"role":"user","content":"Synthetic question"}]);
    let mut failed_tool = body.clone();
    failed_tool["messages"][2]["content"][0]["is_error"] = json!(true);
    failed_tool["messages"][2]["content"][0]["content"] = json!([
        {"type":"text","text":"Synthetic approval required"}
    ]);
    for (name, request) in [
        ("model discovery", models(client, base, token)),
        (
            "plain message",
            post(client, base, "messages", token, &plain),
        ),
        (
            "paired tool continuation",
            post(client, base, "messages", token, body),
        ),
        (
            "paired tool error continuation",
            post(client, base, "messages", token, &failed_tool),
        ),
        (
            "paired tool token count",
            post(client, base, "messages/count_tokens", token, body),
        ),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{name}");
        assert_eq!(
            response
                .headers()
                .get("x-should-retry")
                .and_then(|value| value.to_str().ok()),
            Some("false"),
            "{name}"
        );
        let error: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(error["error"]["type"], "permission_error", "{name}");
    }
}

struct Fixture {
    claim: DeepClaim,
    room: Uuid,
    message: Uuid,
    connections: Vec<i32>,
    added_services: Vec<i32>,
}

impl Fixture {
    async fn create(pool: &PgPool, requester: i32, work: &WorkClaim) -> Self {
        let mut db = pool.begin().await.unwrap();
        let added_services = sqlx::query_scalar(
            "INSERT INTO public.services (code,label,description,connection_schema)
             VALUES ('chat','Chat','','{}'), ('agent','Agent','','{}')
             ON CONFLICT (code) DO NOTHING RETURNING id",
        )
        .fetch_all(&mut *db)
        .await
        .unwrap();
        let connections = sqlx::query_scalar(
            "INSERT INTO public.connections (service_id,agent_id,active)
             SELECT id,$1,true FROM public.services WHERE code IN ('chat','agent') RETURNING id",
        )
        .bind(work.agent_id)
        .fetch_all(&mut *db)
        .await
        .unwrap();
        let directory_connection: i32 = sqlx::query_scalar(
            "SELECT c.id FROM public.connections c
             JOIN public.services s ON s.id=c.service_id AND s.code='agent'
             WHERE c.id=ANY($1)",
        )
        .bind(&connections)
        .fetch_one(&mut *db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
             VALUES ($1,'team_list',true,'enabled')",
        ).bind(directory_connection).execute(&mut *db).await.unwrap();
        let room = native_room::lock_connection(&mut db, work.agent_id)
            .await
            .unwrap()
            .unwrap()
            .create(
                &mut db,
                requester,
                Some("Synthetic approval room"),
                None,
                true,
            )
            .await
            .unwrap()
            .unwrap();
        let target = native_input::lock_target(&mut db, room, requester)
            .await
            .unwrap()
            .unwrap();
        let message = native_input::insert(
            &mut db,
            &target,
            &TextInput {
                client_id: Uuid::new_v4(),
                text: "Synthetic question",
                format: None,
                expected_deep: Some(true),
                reply: None,
                language: "en",
                resource_uris: &[],
                displayed_repository: None,
                project_task_id: None,
                context_hash: None,
                context_service: None,
            },
            None,
        )
        .await
        .unwrap()
        .unwrap();
        let claim = DeepClaim {
            session_id: Uuid::new_v4(),
            submission_id: Uuid::new_v4(),
            lease_token: Uuid::new_v4(),
            agent_id: work.agent_id,
            model_id: work.model_id,
            model_code: work.model_code.clone(),
            reasoning_effort: work.reasoning_effort.clone(),
            request_limit: Some(5),
            driver: DeepDriver::ClaudeEmbedded,
        };
        seed_deep(&mut db, requester, room, message, &claim).await;
        db.commit().await.unwrap();
        Self {
            claim,
            room,
            message,
            connections,
            added_services,
        }
    }

    async fn physical_calls(&self, pool: &PgPool) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM public.llm_calls
             WHERE deep_session_id=$1 OR deep_submission_id=$2 OR agent_run_id=$2",
        )
        .bind(self.claim.session_id)
        .bind(self.claim.submission_id)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn remove(self, pool: &PgPool) {
        let mut db = pool.begin().await.unwrap();
        let identities: Vec<Uuid> =
            sqlx::query_scalar("SELECT user_id FROM public.messenger_room_users WHERE room_id=$1")
                .bind(self.room)
                .fetch_all(&mut *db)
                .await
                .unwrap();
        sqlx::query("DELETE FROM public.deep_sessions WHERE id=$1")
            .bind(self.claim.session_id)
            .execute(&mut *db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM public.messenger_messages WHERE id=$1")
            .bind(self.message)
            .execute(&mut *db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM public.messenger_rooms WHERE id=$1")
            .bind(self.room)
            .execute(&mut *db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM public.messenger_users WHERE id=ANY($1)")
            .bind(identities)
            .execute(&mut *db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM public.connections WHERE id=ANY($1)")
            .bind(self.connections)
            .execute(&mut *db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM public.services WHERE id=ANY($1)")
            .bind(self.added_services)
            .execute(&mut *db)
            .await
            .unwrap();
        db.commit().await.unwrap();
    }
}

async fn seed_deep(
    db: &mut Transaction<'_, Postgres>,
    requester: i32,
    room: Uuid,
    message: Uuid,
    claim: &DeepClaim,
) {
    sqlx::query(
        "INSERT INTO public.deep_sessions (id,room_id,agent_id,requester_user_id,driver_code,target)
         VALUES ($1,$2,$3,$4,'claude_embedded',$5)",
    ).bind(claim.session_id).bind(room).bind(claim.agent_id).bind(requester)
     .bind(json!({
         "provider_code":claim.driver.code(),"transport":"embedded","ready":true,"revision":"",
         "target_ref":format!("agent:{}:driver:{}", claim.agent_id, claim.driver.code()),
         "metadata":{"rust_native_text":true},
     })).execute(&mut **db).await.unwrap();
    sqlx::query(
        "INSERT INTO public.deep_submissions
             (id,session_id,message_id,state,last_sequence,lease_token,lease_until,inference_admission)
         VALUES ($1,$2,$3,'running',0,$4,clock_timestamp()+interval '10 minutes',$5)",
    ).bind(claim.submission_id).bind(claim.session_id).bind(message).bind(claim.lease_token)
     .bind(json!({
         "model_id":claim.model_id,"model_code":claim.model_code,"reasoning_effort":claim.reasoning_effort,
         "request_limit":claim.request_limit,"claim":claim.lease_token,"tool_call_limit":2,"tool_calls_used":0,
     })).execute(&mut **db).await.unwrap();
}
