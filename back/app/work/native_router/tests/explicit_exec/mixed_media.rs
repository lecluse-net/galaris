use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_work_http_mixed_media_batch_preserves_the_approved_image_and_recovers() {
    explicit_journey(Journey::MixedMedia).await
}

pub(super) async fn generate(Json(request): Json<Value>) -> Json<Value> {
    assert_eq!(request["model"], "gpt-image-1");
    let mut buffer = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1024, 1024, image::Rgba([0, 0, 255, 255]))
        .write_to(&mut buffer, image::ImageFormat::Png)
        .unwrap();
    Json(
        json!({"data":[{"b64_json":BASE64.encode(buffer.into_inner())}],
        "usage":{"input_tokens":11,"output_tokens":7,"total_tokens":18}}),
    )
}

pub(super) async fn serve(Json(input): Json<Value>) -> axum::response::Response {
    let model = &input["model"];
    if model == "synthetic-vision" {
        return Json(
            json!({"choices":[{"message":{"content":"A blue tile."}}],"usage":{"cost":0.001}}),
        )
        .into_response();
    }
    let results = input["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .collect::<Vec<_>>();
    let call = |index: i32, id: &str, name: &str, args: Value| {
        assert!(
            input["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == name),
            "missing tool {name}"
        );
        json!({"index":index,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}})
    };
    let delta = if results.is_empty() {
        let args =
            json!({"destination":"file://","width":1024,"height":1024,"prompt":"A blue square."});
        json!({"role":"assistant","tool_calls":[call(0,"draw","image_generate",args)]})
    } else if results[0]["content"].to_string().contains("declined") {
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["tool_call_id"], "draw");
        assert!(
            input["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|tool| tool["function"]["name"] != "image_generate"),
            "an always-denied tool was advertised again"
        );
        json!({"role":"assistant","content":"Image generation declined."})
    } else {
        assert_eq!(results[0]["tool_call_id"], "draw");
        let text = results[0]["content"].as_str().unwrap();
        let file = text
            .split_once("file://")
            .expect("generated file")
            .1
            .get(..36)
            .unwrap();
        let uri = format!("file://{}", Uuid::parse_str(file).unwrap());
        let read = json!({"file":uri,"prompt":"Describe this tile."});
        match results.len() {
            1 => json!({"role":"assistant","tool_calls":[
                call(0,"inspect","image_read",read),
                call(1,"draw-again","image_generate",json!({"prompt":"Another square.","destination":"file://"})),
            ]}),
            3 => {
                for (result, id) in results[1..].iter().zip(["inspect", "draw-again"]) {
                    assert_eq!(result["tool_call_id"], id);
                    assert!(
                        result["content"].to_string().contains("separate"),
                        "{result}"
                    );
                }
                json!({"role":"assistant","tool_calls":[call(0,"retry","image_read",read)]})
            }
            4 => {
                assert_eq!(results[3]["tool_call_id"], "retry");
                assert!(results[3]["content"].to_string().contains("A blue tile."));
                json!({"role":"assistant","tool_calls":[call(0,"inspect-file","file_info",
                    json!({"uri":uri,"include_checksum":true}))]})
            }
            5 => {
                assert_eq!(results[4]["tool_call_id"], "inspect-file");
                let info = &results[4]["content"];
                let info: Value = serde_json::from_str(info.as_str().unwrap())
                    .unwrap_or_else(|_| panic!("missing image metadata: {info}"));
                assert_eq!(info["uri"], uri);
                assert!(info["media_type"].as_str().unwrap().starts_with("image/"));
                assert!(info["size"].as_u64().unwrap() > 0);
                assert_eq!(info["checksum"].as_str().unwrap().len(), 64);
                if input["messages"]
                    .to_string()
                    .contains("Browse the private folder")
                {
                    json!({"role":"assistant","tool_calls":[call(0,"browse","file_list",
                        json!({"uri":"file://"}))]})
                } else {
                    json!({"role":"assistant","tool_calls":[call(0,"export","file_to_pdf",
                        json!({"source":uri,"destination":"file://"}))]})
                }
            }
            6 if results[5]["tool_call_id"] == "browse" => {
                let listing = &results[5]["content"];
                let listing: Value = serde_json::from_str(listing.as_str().unwrap())
                    .unwrap_or_else(|_| panic!("missing private files: {listing}"));
                assert!(
                    listing["entries"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|e| e["uri"] == uri)
                );
                json!({"role":"assistant","tool_calls":[call(0,"bad-target","file_to_pdf",
                    json!({"source":uri,"destination":uri}))]})
            }
            7 => {
                assert_eq!(results[6]["tool_call_id"], "bad-target");
                assert!(
                    results[6]["content"]
                        .to_string()
                        .contains("Invalid tool arguments")
                );
                json!({"role":"assistant","tool_calls":[call(0,"export","file_to_pdf",
                    json!({"source":uri,"destination":"file://"}))]})
            }
            6 | 8 => {
                let last = results.last().unwrap();
                assert_eq!(last["tool_call_id"], "export");
                let export: Value =
                    serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                if results.len() == 8 {
                    // The new PDF must not rewrite the preceding observation.
                    assert!(
                        !results[5]["content"]
                            .as_str()
                            .unwrap()
                            .contains(export["uri"].as_str().unwrap())
                    );
                }
                assert_eq!(export["source_uri"], uri);
                assert_eq!(export["media_type"], "application/pdf");
                let pdf = export["uri"].as_str().unwrap();
                assert_ne!(uri, pdf);
                json!({"role":"assistant","content":format!("A blue tile. {uri} {pdf}")})
            }
            _ => panic!("unexpected tool replay"),
        }
    };
    let finish = if delta["tool_calls"].is_array() {
        "tool_calls"
    } else {
        "stop"
    };
    let event = json!({"id":"media","object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"media","object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":{},"finish_reason":finish}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {event}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    editor: i32,
    token: &str,
    standard: i32,
    provider: i32,
) {
    let _sources = crate::app::mcp::native::install_test_documentation(
        agent,
        crate::app::documentation::Snapshots::fixture(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("app/mcp/fixtures/documentation"),
            false,
        ),
    );
    let root = crate::core::storage::configured_file_root().unwrap();
    assert!(root.starts_with(std::env::temp_dir()));
    let store: Uuid = sqlx::query_scalar(
        "INSERT INTO file_stores(id,code) VALUES(gen_random_uuid(),'disk')
         ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(".store-uuid"), store.to_string()).unwrap();
    sqlx::query("UPDATE llm_providers SET api_key='synthetic-key',provider_type='openai_compatible' WHERE id=$1")
        .bind(provider).execute(pool).await.unwrap();
    // Analysis and generation use different provider contracts. Both
    // endpoints belong to the same loopback fixture.
    let vision: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key,is_active)
         SELECT gen_random_uuid()::text,'openrouter','openrouter',base_url,'synthetic-only',true
         FROM llm_providers WHERE id=$1 RETURNING id",
    )
    .bind(provider)
    .fetch_one(pool)
    .await
    .unwrap();
    let pair: (i32, i32) = sqlx::query_as(
        "WITH models AS (
           INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,input_text,input_image,output_text,output_image)
           VALUES ($1,gen_random_uuid()::text,'gpt-image-1','Synthetic draw','image_generation',true,false,false,true),
                  ($2,gen_random_uuid()::text,'synthetic-vision','Synthetic read','chat',true,true,true,false)
           RETURNING id,output_image)
         SELECT max(id) FILTER (WHERE output_image),max(id) FILTER (WHERE NOT output_image) FROM models",
    )
    .bind(provider)
    .bind(vision)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE llm_profiles SET image_llm_id=$1,vision_llm_id=$2 WHERE text_standard_llm_id=$3",
    )
    .bind(pair.0)
    .bind(pair.1)
    .bind(standard)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges
        WHERE code IN ('FILE_ACCESS','FILE_EDIT','WORK_ACCESS','DOCUMENT_ACCESS') ON CONFLICT DO NOTHING")
        .bind(editor).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema)
        VALUES('multimedia','Media','','{}'),('file_sharing','Files','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services
        WHERE code IN ('multimedia','file_sharing')",
    )
    .bind(agent)
    .execute(pool)
    .await
    .unwrap();

    for (allow, needs_decision) in [(false, true), (true, true), (true, false)] {
        let objective = if needs_decision {
            "<p>Create and describe a blue tile and export it as a PDF.</p>"
        } else {
            "<p>Create and describe a blue tile. Browse the private folder and export the tile as a PDF.</p>"
        };
        let draft = response(
            client
                .post(base)
                .bearer_auth(token)
                .header("X-Editorial-Profile-Version", "1")
                .json(&json!({
                    "label":"Blue square","objective":objective,
                    "agent_id":agent,"forced_route":"EXEC","forced_effort":"standard"
                })),
            StatusCode::CREATED,
        )
        .await;
        let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        // This provider emits a Rig batch in a single OpenAI response. New
        // Works use the SDK, which dispatches one physical callback at a time.
        native_text::historical::forced(pool, work).await;
        response(
            client.post(format!("{base}/{work}/run")).bearer_auth(token),
            StatusCode::OK,
        )
        .await;
        let mut answered = false;
        let start = tokio::time::Instant::now();
        loop {
            let full = response(
                client.get(format!("{base}/{work}/full")).bearer_auth(token),
                StatusCode::OK,
            )
            .await;
            if full["status"] == "ERROR" {
                let error: Option<String> =
                    sqlx::query_scalar("SELECT last_error FROM work WHERE id=$1")
                        .bind(work)
                        .fetch_one(pool)
                        .await
                        .unwrap();
                panic!("Work failed: {error:?}");
            }
            if full["status"] == "SUCCESS" {
                assert_eq!(answered, needs_decision);
                let answer = full["execution_result"]["result"].as_str().unwrap();
                if allow {
                    let uris = answer.strip_prefix("A blue tile. ").unwrap();
                    let (source, output) = uris.split_once(' ').unwrap();
                    let conversions: i64 = sqlx::query_scalar(
                        "SELECT count(*) FROM file_operation_memos WHERE agent_id=$1
                         AND result->'receipt'->>'source_uri'=$2 AND result->'receipt'->>'uri'=$3",
                    )
                    .bind(agent)
                    .bind(source)
                    .bind(output)
                    .fetch_one(pool)
                    .await
                    .unwrap();
                    assert_eq!(conversions, 1, "{answer}");
                } else {
                    assert_eq!(answer, "Image generation declined.");
                }
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "work stalled: {}",
                full["status"]
            );
            let wait: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM service_action_authorizations
                 WHERE context_key=$1 AND status='pending'",
            )
            .bind(format!("work:{work}"))
            .fetch_optional(pool)
            .await
            .unwrap();
            if let Some(id) = wait {
                assert!(needs_decision && !answered, "duplicate authorization");
                let activity = response(
                    client
                        .post(format!("{base}/activity"))
                        .bearer_auth(token)
                        .json(&json!({"work_ids":[work]})),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(activity[0]["operational"]["operational_state"], "WAITING");
                assert_eq!(activity[0]["operational"]["waits"][0]["kind"], "APPROVAL");
                let approvals = base.replace("/work", "/services/action-authorizations");
                let detail = response(
                    client.get(format!("{approvals}/{id}")).bearer_auth(token),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(detail["can_remember"], true);
                let decision = response(
                    client
                        .post(format!("{approvals}/{id}/answer"))
                        .bearer_auth(token)
                        .json(&json!({"approved":allow,"remember":true})),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(decision["accepted"], true);
                answered = true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let calls: (i64, i64, i64) = sqlx::query_as(
            "SELECT count(*) FILTER(WHERE purpose='image.generation'),
           count(*) FILTER(WHERE purpose='image.analysis'),
           count(*) FILTER(WHERE status='failed') FROM llm_calls WHERE work_id=$1",
        )
        .bind(work)
        .fetch_one(pool)
        .await
        .unwrap();
        // Identical vision prompts can reuse this agent's private analysis.
        assert_eq!(calls.0, i64::from(allow));
        assert_eq!(calls.2, 0);
        if needs_decision {
            assert_eq!(calls.1, i64::from(allow));
        }
        let reports: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_agg(jsonb_build_array(tool->>'name', tool->>'status') ORDER BY ord)
             FROM llm_calls c, jsonb_array_elements(c.tool_calls) WITH ORDINALITY AS t(tool, ord)
             WHERE c.work_id=$1 AND c.purpose='agent.exec'
             GROUP BY c.id ORDER BY c.started_at,c.id",
        )
        .bind(work)
        .fetch_all(pool)
        .await
        .unwrap();
        let expected = if allow {
            let mut steps = vec![
                json!([["image_generate", "completed"]]),
                json!([["image_read", "rejected"], ["image_generate", "rejected"]]),
                json!([["image_read", "completed"]]),
                json!([["file_info", "completed"]]),
            ];
            if !needs_decision {
                steps.push(json!([["file_list", "completed"]]));
                steps.push(json!([["file_to_pdf", "rejected"]]));
            }
            steps.push(json!([["file_to_pdf", "completed"]]));
            Value::Array(steps)
        } else {
            json!([[["image_generate", "rejected"]]])
        };
        assert_eq!(json!(reports), expected);
        let generated: (i64, i64) = sqlx::query_as(
            "SELECT count(*), count(*) FILTER(WHERE decision_source='human')
             FROM service_action_authorizations WHERE context_key=$1 AND capability_name='image_generate'
               AND status=$2",
        )
        .bind(format!("work:{work}"))
        .bind(if allow { "completed" } else { "denied" })
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(generated, (1, if needs_decision { 1 } else { 0 }));
        let parked: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM work_attempts WHERE work_id=$1 AND status='WAITING_APPROVAL')",
        )
        .bind(work)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(
            parked, needs_decision,
            "an enabled tool must not pause the Work"
        );
        if !allow {
            // Restore the synthetic connection's inherited policy for the
            // positive journeys, only if this exact denial was persisted.
            let reset = sqlx::query(
                "DELETE FROM connection_function_state p USING service_action_authorizations a
                 WHERE a.context_key=$1 AND a.capability_name='image_generate'
                   AND a.status='denied' AND a.mode='disabled' AND a.policy_source='connection'
                   AND p.connection_id=a.connection_id AND p.capability_kind='tool'
                   AND p.function_name=a.capability_name AND NOT p.enabled AND p.state='disabled'",
            )
            .bind(format!("work:{work}"))
            .execute(pool)
            .await
            .unwrap();
            assert_eq!(reset.rows_affected(), 1);
        }
    }
}
