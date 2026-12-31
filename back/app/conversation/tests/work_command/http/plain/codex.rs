use super::*;
use crate::app::inference::rig::codex_test_endpoint::Fixture;

pub(super) const BACKUP: &str = "synthetic-standard-secondary";
const DIRECTORY: &str = "Find the lighthouse team in the directory.";
const TEAM_ANSWER: &str = "I found the lighthouse team.";
const GREETING: &str = "Hello from the lighthouse.";
const ANSWER: &str = "Hello, keeper!";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Scenario {
    Greeting,
    NoExecutor,
    Available,
    Execute,
    Interrupted,
    TruncatedDecision { revoke: bool, missing: bool },
    ExecuteQuota,
    HighQuota,
    Directive,
    DirectiveQuota,
    Alternate,
    Exhausted,
    AfterTool,
    StreamQuota,
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_codex_greeting_with_optional_and_open_tool_arguments() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::Greeting)).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_codex_reports_missing_executor_without_creating_work() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::NoExecutor)).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_codex_quota_after_tool_keeps_the_receipt() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    for scenario in [Scenario::AfterTool, Scenario::StreamQuota] {
        serve_journey(Journey::Codex(scenario)).await;
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_codex_returns_the_tool_receipt() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::Available)).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_codex_quota_preserves_tools_on_fallback() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::Exhausted)).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_codex_executes_with_the_same_profile() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::Execute)).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_codex_recovers_from_truncated_decision() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    for (revoke, missing) in [(false, false), (false, true), (true, true)] {
        serve_journey(Journey::Codex(Scenario::TruncatedDecision {
            revoke,
            missing,
        }))
        .await
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_codex_work_quota_keeps_receipt_and_tier() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::ExecuteQuota)).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_codex_high_quota_without_stock_questions() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::HighQuota)).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_codex_explicit_work_prepares_and_executes() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::Directive)).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_codex_explicit_quota_uses_the_preparation_profile() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::DirectiveQuota)).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_quota_then_codex_retains_tools() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::Alternate)).await
}

impl Scenario {
    pub(super) fn directive(self) -> bool {
        matches!(self, Self::Directive | Self::DirectiveQuota)
    }

    pub(super) fn work_quota(self) -> bool {
        matches!(self, Self::ExecuteQuota | Self::HighQuota)
    }

    pub(super) fn executes(self) -> bool {
        self.directive()
            || matches!(self, Self::Execute | Self::Interrupted | Self::TruncatedDecision { .. })
            || self.work_quota()
    }
}

/// The HTTP handlers and workers have different connections. Restore both
/// global settings, even if an assertion fails in this serial database test.
pub(super) async fn with_global_profiles(
    pool: &PgPool,
    exercise: impl std::future::Future<Output = ()>,
) {
    use futures_util::FutureExt;
    use std::panic::{AssertUnwindSafe, resume_unwind};

    let previous: Option<Option<String>> =
        sqlx::query_scalar("SELECT value FROM params WHERE name='llm_profile_id'")
            .fetch_optional(pool)
            .await
            .unwrap();
    let fallback: Option<i32> =
        sqlx::query_scalar("SELECT id FROM llm_profiles WHERE is_default_fallback")
            .fetch_optional(pool)
            .await
            .unwrap();
    let result = AssertUnwindSafe(exercise).catch_unwind().await;
    let mut tx = pool.begin().await.unwrap();
    if let Some(value) = previous {
        sqlx::query("UPDATE params SET value=$1 WHERE name='llm_profile_id'")
            .bind(value)
            .execute(&mut *tx)
            .await
            .unwrap();
    } else {
        sqlx::query("DELETE FROM params WHERE name='llm_profile_id'")
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE llm_profiles SET is_default_fallback=false WHERE is_default_fallback")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE llm_profiles SET is_default_fallback=true WHERE id=$1")
        .bind(fallback)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    result.unwrap_or_else(|error| resume_unwind(error));
}

pub(super) async fn configure(
    pool: &PgPool,
    source: &Source,
    low: i32,
    url: &str,
    key: &Encryption,
    scenario: Scenario,
) -> Fixture {
    let suffix = match scenario {
        Scenario::Greeting => "-greeting:fast",
        Scenario::Available => "",
        Scenario::Execute => "-execute:fast",
        Scenario::Interrupted => "-interrupted:fast",
        Scenario::TruncatedDecision { .. } => "-truncated:fast",
        Scenario::Directive => "-directive",
        Scenario::DirectiveQuota => "-prepare-limit",
        Scenario::Alternate => "-alternate",
        Scenario::ExecuteQuota | Scenario::HighQuota => "-work-limit",
        Scenario::NoExecutor => "-missing",
        Scenario::Exhausted => "-quota",
        Scenario::AfterTool => "-after",
        Scenario::StreamQuota => "-stream-limit",
    };
    let model = format!("synthetic-codex-sse-{}{suffix}", source.room.simple());
    let fixture = Fixture::loopback(
        &model,
        format!("{}/backend-api/codex", url.trim_end_matches("/v1")),
    );
    let credential = key.encrypt(
        &json!({
            "access_token":"synthetic-chat-access", "expires_at":chrono::Utc::now().timestamp()+3600
        })
        .to_string(),
    );
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,user_id,subscription_acknowledged,oauth_credentials)
         VALUES($1,'openai-chatgpt','openai_chatgpt',$2,$3,true,$4) RETURNING id"
    ).bind(&model).bind(crate::bridge::openai::CHATGPT_PROFILE.base_url)
        .bind(source.requester).bind(credential).fetch_one(pool).await.unwrap();
    let provider = if scenario.executes() {
        // The configured catalogue entry is a template. Only the requester's
        // live connection can actually send calls, in both Chat and Work.
        sqlx::query_scalar(
            "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,is_active)
             VALUES($1,'openai-chatgpt','openai_chatgpt',$2,false) RETURNING id",
        )
        .bind(format!("{model}-template"))
        .bind(crate::bridge::openai::CHATGPT_PROFILE.base_url)
        .fetch_one(pool)
        .await
        .unwrap()
    } else {
        provider
    };
    sqlx::query(
        "UPDATE llms SET llm_provider_id=$2,llm_name=$3,is_subscription=$4,
            cost_per_input_token=1000,cost_per_output_token=2000 WHERE id=$1",
    )
    .bind(low)
    .bind(provider)
    .bind(model)
    .bind(scenario != Scenario::Execute)
    .execute(pool)
    .await
    .unwrap();
    // Work dispatch has its own Decision slot, independent of the Chat model.
    sqlx::query(
        "WITH provider AS (
            INSERT INTO llm_providers(name,provider_type,base_url)
            VALUES($1,'decision',$2) RETURNING id
         ), decision AS (
            INSERT INTO llms(llm_provider_id,code,llm_name,label,service_capabilities,is_subscription,cost_per_input_token,cost_per_output_token)
            SELECT id,$1,'decisions','Decision fixture','[\"decision\"]',true,1000,2000 FROM provider RETURNING id
         )
         UPDATE llm_profiles SET decision_llm_id=decision.id,decision_fallback_policy='text_on_failure'
         FROM decision WHERE text_low_llm_id=$3"
    ).bind(format!("decision-{}", source.room.simple())).bind(url.trim_end_matches("/v1"))
        .bind(low).execute(pool).await.unwrap();
    if scenario == Scenario::Greeting {
        sqlx::query(
            "INSERT INTO role_privileges (role_id,privilege_id)
                     SELECT $1,id FROM privileges WHERE code='PROCESS_LAUNCH'",
        )
        .bind(source.role)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO services(code,label,description,connection_schema)
                     VALUES('process','Process','','{}'),('agent','Agent','','{}') ON CONFLICT(code) DO NOTHING")
            .execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO connections(service_id,agent_id,active)
                     SELECT id,$1,true FROM services WHERE code IN ('process','agent')",
        )
        .bind(source.agent)
        .execute(pool)
        .await
        .unwrap();
    } else if scenario.executes() {
        let high = scenario == Scenario::HighQuota;
        sqlx::query(
            "UPDATE llm_profiles SET text_standard_llm_id=$1,
                     text_high_llm_id=CASE WHEN $2 THEN $1 ELSE text_high_llm_id END
                     WHERE text_low_llm_id=$1",
        )
        .bind(low)
        .bind(high)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO services(code,label,description,connection_schema)
                     VALUES('agent','Agent','','{}') ON CONFLICT(code) DO NOTHING",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO connections(service_id,agent_id,active)
             SELECT id,$1,true FROM services WHERE code='agent'",
        )
        .bind(source.agent)
        .execute(pool)
        .await
        .unwrap();
        if scenario.work_quota() || scenario == Scenario::DirectiveQuota {
            // Only the chosen execution slot is available on the secondary.
            // Chat's low slot cannot substitute for the selected effort.
            sqlx::query(
                "WITH backup AS (
                    INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token,is_subscription)
                    VALUES($1,$2,$3,'Synthetic executor',1000,2000,true) RETURNING id
                 ), profile AS (
                    INSERT INTO llm_profiles(code,label,created_at,updated_at,text_standard_llm_id,text_high_llm_id)
                    SELECT $2,'Synthetic secondary',now(),now(),
                           CASE WHEN NOT $5 THEN id END,CASE WHEN $5 THEN id END
                    FROM backup RETURNING id
                 ) UPDATE agents SET fallback_profile_id=profile.id FROM profile WHERE agents.id=$4",
            )
            .bind(source.provider)
            .bind(format!("secondary-{}", source.room.simple()))
            .bind(BACKUP)
            .bind(source.agent)
            .bind(high)
            .execute(pool)
            .await
            .unwrap();
        }
        if scenario.work_quota() {
            // Inherit both profile bindings, including the fallback slot.
            let mut tx = pool.begin().await.unwrap();
            sqlx::query(
                "UPDATE llm_profiles SET is_default_fallback=false WHERE is_default_fallback",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "UPDATE llm_profiles SET is_default_fallback=true WHERE id=(
                SELECT fallback_profile_id FROM agents WHERE id=$1)",
            )
            .bind(source.agent)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO params(name,value)
                SELECT 'llm_profile_id',profile_id::text FROM agents WHERE id=$1
                ON CONFLICT(name) DO UPDATE SET value=excluded.value",
            )
            .bind(source.agent)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query(
                "UPDATE agents SET profile_id=NULL, fallback_profile_id=NULL,
                agent_driver='claude_embedded' WHERE id=$1",
            )
            .bind(source.agent)
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
    } else if scenario == Scenario::Alternate {
        // The authorized connection may be in the secondary profile too.
        sqlx::query(
            "WITH primary_model AS (
                INSERT INTO llms(llm_provider_id,code,llm_name,label)
                VALUES($1,$2,'synthetic-empty-primary','Empty primary') RETURNING id
             ), secondary AS (
                INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id)
                SELECT $2,'Synthetic secondary',now(),now(),$3 RETURNING id
             ), assigned AS (
                UPDATE agents SET fallback_profile_id=secondary.id FROM secondary
                WHERE agents.id=$4 RETURNING profile_id
             )
             UPDATE llm_profiles SET text_low_llm_id=primary_model.id FROM primary_model,assigned
             WHERE llm_profiles.id=assigned.profile_id",
        )
        .bind(source.provider)
        .bind(format!("ordinary-{}", source.room.simple()))
        .bind(low)
        .bind(source.agent)
        .execute(pool)
        .await
        .unwrap();
    } else if scenario == Scenario::NoExecutor {
        sqlx::query("UPDATE llm_profiles SET text_standard_llm_id=NULL WHERE text_low_llm_id=$1")
            .bind(low)
            .execute(pool)
            .await
            .unwrap();
    } else if scenario != Scenario::Available {
        let profile: i32 = sqlx::query_scalar(
            "WITH backup AS (
                INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
                VALUES($1,$2,$3,'Synthetic secondary',1000,2000) RETURNING id)
             INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_llm_id)
             SELECT $2,'Synthetic secondary',now(),now(),id FROM backup RETURNING id"
        ).bind(source.provider).bind(format!("backup-{}", source.room.simple())).bind(LOW_MODEL)
            .fetch_one(pool).await.unwrap();
        sqlx::query("UPDATE agents SET fallback_profile_id=$2 WHERE id=$1")
            .bind(source.agent)
            .bind(profile)
            .execute(pool)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE messenger_rooms SET external_id=$2 WHERE id=$1")
        .bind(source.room)
        .bind(if scenario == Scenario::Greeting {
            format!("chat:direct:{}:{}", source.agent, source.requester)
        } else {
            format!(
                "chat:direct:{}:{}:{}",
                source.agent, source.requester, source.room
            )
        })
        .execute(pool)
        .await
        .unwrap();
    fixture
}

pub(super) async fn decide(
    State(fixture): State<Arc<DispatcherFixture>>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    assert!(!body.to_string().contains("is_subscription"));
    fixture.calls.lock().unwrap().push(Phase::Dispatch);
    if fixture.truncated_decision {
        fixture.started.add_permits(1);
        fixture.release.acquire().await.unwrap().forget();
    }
    assert!(
        body["questions"]["organization"]["criteria"]
            .get("clarify")
            .is_some(),
        "Chat can deliver an organization question for a closed decision"
    );
    let mut answers = json!({});
    for (field, question) in body["questions"].as_object().unwrap() {
        let choice = match field.as_str() {
            "dispatch" if fixture.high_quota => "EXEC:high",
            "dispatch" => "EXEC:standard",
            "effort" if fixture.high_quota => "high",
            "effort" => "standard",
            "language" => "en",
            "organization" if fixture.interrupt => "tracked",
            "organization" => "direct",
            _ => panic!("unexpected decision {field}"),
        };
        assert!(question["criteria"].get(choice).is_some(), "{question}");
        answers[field] = json!({"type":"choice","choice":choice,"confidence":1.0});
    }
    if fixture.missing_answer {
        answers.as_object_mut().unwrap().remove("dispatch");
    }
    Json(json!({"model":body["model"],"id":"synthetic-work-decision",
        "answers":answers,"usage":{"input_tokens":8,"output_tokens":0,"truncated":fixture.truncated_decision,"truncated_questions":[]}}))
}

pub(super) async fn reply(
    State(fixture): State<Arc<DispatcherFixture>>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    assert!(!body.to_string().contains("is_subscription"));
    let names: Vec<_> = body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    let work = body
        .to_string()
        .contains("Carry out the authorized objective");
    let fallback = body["input"]
        .to_string()
        .contains("Decision questions (JSON):");
    let prepare = !work && !fallback && names.contains(&"final_result");
    if fallback {
        assert!(fixture.missing_answer);
        assert!(body["input"].to_string().contains(PREPARED_CONTEXT));
        assert_eq!(names, ["final_result"]);
    } else if prepare {
        assert!(body.to_string().contains(SUBMIT_DEMAND));
    } else if work {
        assert!(names.contains(&"team_list"), "{names:?}");
        assert!(body.to_string().contains(PREPARED_CONTEXT));
    } else {
        for required in ["work_run", "work_list", "work_get"] {
            assert!(names.contains(&required), "missing {required} in {names:?}");
        }
        assert!(!names.contains(&"work_pause"));
    }
    let model = body["model"].as_str().unwrap();
    let greeting = model.ends_with("-greeting");
    let directory = greeting && body["input"].to_string().contains(DIRECTORY);
    if greeting {
        assert_eq!(body["service_tier"], "priority");
        assert!(body["input"].to_string().contains(GREETING));
        assert!(names.contains(&"team_list"), "{names:?}");
        for tool in body["tools"].as_array().unwrap() {
            jsonschema::validator_for(&tool["parameters"]).unwrap();
        }
        let process = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "process_prepare")
            .expect("Process tool");
        let input = &process["parameters"]["properties"]["input"]["anyOf"][0];
        assert_eq!(input["additionalProperties"], true);
        assert_eq!(
            process["strict"], false,
            "Strict functions cannot accept open input objects"
        );
    }
    if !work && !prepare && !fallback {
        let submit = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "work_run")
            .unwrap();
        assert_eq!(submit["parameters"]["required"], json!(["objective"]));
    }
    if model.ends_with("-quota")
        || (prepare && model.ends_with("-prepare-limit"))
        || ((model.ends_with("-after") || (work && model.ends_with("-work-limit")))
            && body["input"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["type"] == "function_call_output"))
    {
        if work && fixture.high_quota {
            fixture.started.add_permits(1);
            fixture.release.acquire().await.unwrap().forget();
        }
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error":{"message":"Quota exhausted"}})),
        )
            .into_response();
    }
    let input = body["input"].as_array().unwrap();
    let output = input
        .iter()
        .find(|item| item["type"] == "function_call_output");
    if work && fixture.interrupt && output.is_some() {
        fixture.started.add_permits(1);
        fixture.release.acquire().await.unwrap().forget();
    }
    if model.ends_with("-stream-limit") && output.is_some() {
        let failure = json!({"type":"error","error":{"code":"usage_limit_reached","message":"Synthetic failure"}});
        return (
            [(CONTENT_TYPE, "text/event-stream")],
            format!("event: error\ndata: {failure}\n\n"),
        )
            .into_response();
    }
    let mut frames = String::new();
    let mut sequence = 0;
    let mut emit = |kind: &str, mut data: Value| {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(sequence);
        sequence += 1;
        frames.push_str(&format!("event: {kind}\ndata: {data}\n\n"));
    };
    let mut response = json!({"object":"response","id":"resp_shell","model":body["model"],
        "created_at":101,"status":"in_progress","error":null,"output":[]});
    emit("response.created", json!({"response":response}));
    let reply = if directory || work {
        output.map(|result| {
            assert_eq!(result["call_id"], "call_shell");
            let page: Value = serde_json::from_str(result["output"].as_str().unwrap()).unwrap();
            assert_eq!(page["limit"], 1);
            assert!(
                page["items"].as_array().unwrap().iter().any(|entry| {
                    entry["name"]
                        .as_str()
                        .is_some_and(|name| name.starts_with("Synthetic lighthouse team"))
                }),
                "{page}"
            );
            if work { super::ANSWER } else { TEAM_ANSWER }
        })
    } else if greeting {
        assert!(output.is_none());
        Some(ANSWER)
    } else {
        output.map(|result| {
            assert_eq!(result["call_id"], "call_shell");
            let output = result["output"].as_str().unwrap();
            if model.ends_with("-missing") {
                assert!(output.contains("Work was not created"), "{output}");
                "No Work model is available."
            } else {
                let receipt: Value = serde_json::from_str(output)
                    .unwrap_or_else(|_| panic!("missing Work receipt, tool returned {output}"));
                assert_eq!(receipt["created"], true);
                assert_eq!(receipt["queued"], true);
                "The synthetic Work has been queued."
            }
        })
    };
    if !work && model.ends_with("-execute") && reply.is_some() {
        fixture.started.add_permits(1);
        fixture.release.acquire().await.unwrap().forget();
    }
    let mut item = if let Some(text) = reply {
        fixture
            .calls
            .lock()
            .unwrap()
            .push(if work { Phase::Execute } else { Phase::Confirm });
        let mut item = json!({"type":"message","id":"msg_shell","role":"assistant","status":"in_progress","content":[]});
        emit(
            "response.output_item.added",
            json!({"output_index":0,"item":item}),
        );
        let part = json!({"type":"output_text","text":text,"annotations":[]});
        emit(
            "response.content_part.added",
            json!({"output_index":0,"item_id":"msg_shell","content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}),
        );
        emit(
            "response.output_text.delta",
            json!({"output_index":0,"item_id":"msg_shell","content_index":0,"delta":text}),
        );
        emit(
            "response.output_text.done",
            json!({"output_index":0,"item_id":"msg_shell","content_index":0,"text":text}),
        );
        emit(
            "response.content_part.done",
            json!({"output_index":0,"item_id":"msg_shell","content_index":0,"part":part}),
        );
        item["content"] = json!([part]);
        item
    } else {
        let (phase, name, args) = if fallback {
            (
                Phase::Dispatch,
                "final_result",
                json!({"selections":{"dispatch":"EXEC:standard","language":"en","organization":"direct"}}),
            )
        } else if prepare {
            (
                Phase::Prepare,
                "final_result",
                json!({
                    "label":PREPARED_LABEL,"objective":format!("<p>{PREPARED_CONTEXT}</p>"),"write_targets":[]
                }),
            )
        } else if directory || work {
            (
                Phase::Directory,
                "team_list",
                json!({"search":"lighthouse team","limit":"1"}),
            )
        } else {
            (
                Phase::Submit,
                "work_run",
                json!({"label":"Synthetic shell","objective":format!("<p>{PREPARED_CONTEXT}"),"mode":"exec"}),
            )
        };
        fixture.calls.lock().unwrap().push(phase);
        let args = args.to_string();
        let mut item = json!({"type":"function_call","id":"fc_shell","status":"in_progress",
            "call_id":"call_shell","name":name,"arguments":""});
        emit(
            "response.output_item.added",
            json!({"output_index":0,"item":item}),
        );
        emit(
            "response.function_call_arguments.delta",
            json!({"output_index":0,"item_id":"fc_shell","delta":args}),
        );
        emit(
            "response.function_call_arguments.done",
            json!({"output_index":0,"item_id":"fc_shell","arguments":args}),
        );
        item["arguments"] = json!(args);
        item
    };
    item["status"] = json!("completed");
    emit(
        "response.output_item.done",
        json!({"output_index":0,"item":item}),
    );
    response["status"] = json!("completed");
    response["output"] = json!([item]);
    response["usage"] = json!({"input_tokens":13,"output_tokens":6,"total_tokens":19});
    emit("response.completed", json!({"response":response}));
    ([(CONTENT_TYPE, "text/event-stream")], frames).into_response()
}

pub(super) async fn ordinary_chat(
    pool: &PgPool,
    client: &reqwest::Client,
    endpoint: &str,
    sender: &str,
    fixture: &DispatcherFixture,
) {
    for (text, expected) in [(GREETING, ANSWER), (DIRECTORY, TEAM_ANSWER)] {
        let request = json!({"client_message_id":Uuid::new_v4(),"text":text,"text_format":"composer","expected_deep":false,"language":"en"});
        let (status, receipt) = send(client, endpoint, sender, &request).await;
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        let input = serde_json::from_value(receipt["id"].clone()).unwrap();
        delivered_without_new_work(pool, input).await;
        let replies: Vec<String> = sqlx::query_scalar(
            "SELECT m.text FROM conversation_round_messages i
             JOIN conversation_round_messages o ON o.round_id=i.round_id AND o.role='output'
             JOIN messenger_messages m ON m.id=o.message_id WHERE i.message_id=$1 AND i.role='input'"
        ).bind(input).fetch_all(pool).await.unwrap();
        assert_eq!(replies, [expected]);
    }
    assert_eq!(
        *fixture.calls.lock().unwrap(),
        [Phase::Confirm, Phase::Directory, Phase::Confirm]
    );
}

pub(super) async fn verify(
    pool: &PgPool,
    input: Uuid,
    fixture: &DispatcherFixture,
    owner: i32,
    scenario: Scenario,
) {
    if scenario.executes() {
        let result = tokio::time::timeout(Duration::from_secs(22), async {
            loop {
                if let Some(work) = completed(pool, input).await {
                    break work;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "missing Work receipt, phases {:?}",
                fixture.calls.lock().unwrap()
            )
        });
        if matches!(scenario, Scenario::TruncatedDecision { revoke: true, .. }) {
            assert_eq!(result.status, "ERROR");
            assert_eq!(result.attempt_count, 1);
            let calls: Vec<(String, String)> =
                sqlx::query_as("SELECT purpose,status::text FROM llm_calls WHERE work_id=$1")
                    .bind(result.work)
                    .fetch_all(pool)
                    .await
                    .unwrap();
            assert_eq!(calls, [("agent.dispatch".to_owned(), "failed".to_owned())]);
            assert_eq!(
                *fixture.calls.lock().unwrap(),
                [Phase::Submit, Phase::Confirm, Phase::Dispatch]
            );
            return;
        }
        assert_eq!(result.status, "SUCCESS", "{:?}", result.execution);
        assert_eq!(result.attempt_count, 2);
        let driver: String = sqlx::query_scalar(
            "SELECT data#>>'{agent_run,driver_code}' FROM work_attempts WHERE work_id=$1 AND attempt_number=2",
        ).bind(result.work).fetch_one(pool).await.unwrap();
        assert_eq!(driver, "claude_embedded");
        assert_eq!(result.notified_attempt, result.attempt_count);
        assert_eq!(result.execution.unwrap()["result"], super::ANSWER);
        let counts: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE c.status='failed'),
                    count(*) FILTER (WHERE c.fallback_from_llm_id IS NOT NULL AND c.status='completed'),
                    count(*) FILTER (WHERE c.tool_calls->0->>'name'='team_list')
             FROM llm_calls c WHERE c.work_id=$1 AND c.requester_user_id=$2 AND c.purpose='agent.exec'",
        )
        .bind(result.work)
        .bind(owner)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(
            counts,
            if scenario.work_quota() {
                (3, 1, 1, 1)
            } else {
                (2, 0, 0, 1)
            }
        );
        // The same transport works with either price. The ordinary backup
        // also supports a zero charge with a positive inference value.
        let valued: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM llm_calls WHERE work_id=$1 AND status='completed'
             AND purpose='agent.exec' AND inference_cost>0 AND is_subscription=$2
             AND cost=CASE WHEN $2 THEN 0 ELSE inference_cost END",
        )
        .bind(result.work)
        .bind(scenario != Scenario::Execute)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(valued, 2);
        let decisions: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM llm_calls WHERE work_id=$1 AND status='completed'
             AND requested_model='decisions' AND is_subscription AND cost=0 AND inference_cost>0",
        )
        .bind(result.work)
        .fetch_one(pool)
        .await
        .unwrap();
        if fixture.missing_answer {
            assert_eq!(decisions, 0);
            let recovered: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM llm_calls first_call JOIN llm_calls backup
                    ON backup.work_attempt_id=first_call.work_attempt_id
                   AND backup.fallback_from_llm_id=first_call.llm_id
                 WHERE first_call.work_id=$1 AND first_call.purpose='agent.dispatch'
                   AND first_call.status='failed' AND first_call.requested_model='decisions'
                   AND backup.purpose='agent.dispatch' AND backup.status='completed'
                   AND backup.requester_user_id=$2 AND backup.fallback_reason IS NOT NULL",
            )
            .bind(result.work)
            .bind(owner)
            .fetch_one(pool)
            .await
            .unwrap();
            assert_eq!(recovered, 1);
        } else {
            assert_eq!(decisions, 1);
        }
        if scenario == Scenario::DirectiveQuota {
            let preparation: (i64, i64) = sqlx::query_as(
                "SELECT count(*), count(*) FILTER(WHERE c.fallback_from_llm_id IS NOT NULL AND c.status='completed')
                 FROM llm_calls c JOIN conversation_round_messages r ON r.round_id=c.conversation_round_id
                 WHERE r.message_id=$1 AND c.purpose='conversation.work_objective'",
            ).bind(input).fetch_one(pool).await.unwrap();
            assert_eq!(preparation, (2, 1));
        }
        let mut expected = if scenario.directive() {
            vec![Phase::Prepare]
        } else {
            vec![Phase::Submit, Phase::Confirm]
        };
        if fixture.missing_answer {
            expected.push(Phase::Dispatch);
        }
        expected.extend([Phase::Dispatch, Phase::Directory, Phase::Execute]);
        assert_eq!(*fixture.calls.lock().unwrap(), expected);
        return;
    }
    if scenario == Scenario::NoExecutor {
        delivered_without_new_work(pool, input).await;
        assert_eq!(
            *fixture.calls.lock().unwrap(),
            [Phase::Submit, Phase::Confirm]
        );
        return;
    }
    let work = acknowledged(pool, input).await;
    // Keep this synthetic Work out of later scheduler tests once the slot is released.
    sqlx::query("UPDATE work SET paused=true WHERE id=$1")
        .bind(work)
        .execute(pool)
        .await
        .unwrap();
    if scenario != Scenario::Available {
        let counts: (i64, i64, i64) = sqlx::query_as(
            "SELECT count(DISTINCT w.id),
                    count(*) FILTER(WHERE c.fallback_from_llm_id IS NULL AND c.status='failed'),
                    count(*) FILTER(WHERE c.fallback_from_llm_id IS NOT NULL AND c.status='completed')
             FROM work w JOIN conversation_work_links l ON l.work_id=w.id
             JOIN llm_calls c ON c.conversation_round_id=l.round_id
             WHERE w.messenger_message_id=$1 AND c.requester_user_id=$2"
        ).bind(input).bind(owner).fetch_one(pool).await.unwrap();
        if matches!(
            scenario,
            Scenario::AfterTool | Scenario::StreamQuota | Scenario::Alternate
        ) {
            let successes = if scenario == Scenario::Alternate {
                2
            } else {
                1
            };
            assert_eq!(counts, (1, 1, successes), "Work {work}");
            assert_eq!(
                *fixture.calls.lock().unwrap(),
                [Phase::Submit, Phase::Confirm]
            );
        } else {
            assert_eq!(counts, (1, 1, 7), "Work {work}");
        }
        assert_eq!(fixture.calls.lock().unwrap().last(), Some(&Phase::Confirm));
        return;
    }
    assert_eq!(
        *fixture.calls.lock().unwrap(),
        [Phase::Submit, Phase::Confirm]
    );
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(DISTINCT w.id),count(c.id),count(p.call_id)
         FROM work w JOIN conversation_work_links l ON l.work_id=w.id
         JOIN llm_calls c ON c.conversation_round_id=l.round_id
         LEFT JOIN llm_provider_permits p ON p.call_id=c.id
         WHERE w.messenger_message_id=$1 AND c.is_subscription AND c.user_id=$2
           AND c.status='completed' AND c.provider_code='openai-chatgpt'",
    )
    .bind(input)
    .bind(owner)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(counts, (1, 2, 0), "Work {work}");
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_codex_retries_interrupted_tracked_work() {
    let _slot = crate::bridge::openai::codex::FIXTURE_LOCK.lock().await;
    serve_journey(Journey::Codex(Scenario::Interrupted)).await
}

pub(super) async fn retry_interrupted(
    pool: &PgPool, source: &Source, client: &reqwest::Client, endpoint: &str,
    sender: &str, fixture: &DispatcherFixture, work: Uuid,
) {
    tokio::time::timeout(Duration::from_secs(30), async {
        fixture.started.acquire().await.unwrap().forget();
        let expired = sqlx::query("UPDATE llm_inference_attempts SET lease_expires_at=clock_timestamp()
            WHERE status='running' AND inference_id=(SELECT (data#>>'{native_text,inference_id}')::uuid
                FROM work_attempts WHERE work_id=$1 AND attempt_number=2)")
            .bind(work).execute(pool).await.unwrap();
        assert_eq!(expired.rows_affected(), 1);
        crate::app::inference::store::InferenceStore::new(pool.clone()).recover_expired().await.unwrap();
        fixture.release.add_permits(2);
        let revision = loop {
            if let Some(rev) = sqlx::query_scalar::<_, i32>(
                "SELECT revision FROM work WHERE id=$1 AND status='ERROR' AND data->>'organization'='tracked'")
                .bind(work).fetch_optional(pool).await.unwrap() {
                break rev;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
            SELECT $1,id FROM privileges WHERE code IN ('WORK_ACCESS','WORK_EDIT') ON CONFLICT DO NOTHING")
            .bind(source.role).execute(pool).await.unwrap();
        let base = endpoint.split_once("/api/chat/").unwrap().0;
        let retry = || client.post(format!("{base}/api/work/{work}/retry")).bearer_auth(sender)
            .json(&json!({"expected_revision":revision}));
        assert_eq!(retry().send().await.unwrap().status(), StatusCode::OK);
        assert_eq!(retry().send().await.unwrap().status(), StatusCode::CONFLICT);
        loop {
            let (status, error, count): (String, Option<String>, i32) = sqlx::query_as(
                "SELECT status::text,last_error,attempt_count FROM work WHERE id=$1")
                .bind(work).fetch_one(pool).await.unwrap();
            assert_ne!(status, "ERROR", "{error:?}");
            if status == "SUCCESS" {
                assert_eq!(count, 3);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let calls: (i64,i64) = sqlx::query_as("SELECT count(DISTINCT agent_run_id),
            count(*) FILTER(WHERE tool_calls->0->>'name'='team_list')
            FROM llm_calls WHERE work_id=$1 AND purpose='agent.exec'")
            .bind(work).fetch_one(pool).await.unwrap();
        assert_eq!(calls, (1,1));
    }).await.expect("resume the interrupted turn with its directory receipt");
}
