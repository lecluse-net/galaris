use super::executor;
use crate::app::{
    lab::{
        privileges::read_privileges,
        routes::tests::{reader, serve},
    },
    inference::transport::provider_transport,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

// The exact prompt, including whitespace, affects benchmark fingerprints.
// Reference digests from Python build_executor_benchmark_prompt and prompt().
#[test]
fn executor_previews_match_frozen_benchmark_messages() {
    let plain = json!({"variable_value":"Sample reading"});
    let rich = json!({"variable_value":"  Synthèse  ","context":{"available_tools":["file_read","work_run"],"goal_referrer_type":"AGENT","resources":["sample"],"available_processes":[{"code":"read"}],"work_only_services":[{"code":"archive","label":"Archive"}]}});
    let digest = |value: &Value| hex::encode(Sha256::digest(value.as_str().unwrap().as_bytes()));
    for (key, item, system, candidate) in [
        (
            "work_executor",
            &plain,
            "d9f6903bac7dfbe0b64a3e8b4d037e98da7c15357bcc021f9d8436639cd50b9c",
            "9419bbcf924832635b52f7b8d834980a646c089695c430a13d82a07af2a0a373",
        ),
        (
            "work_executor",
            &rich,
            "43f88412435951326a61bcbc21e366f11fe9a5de9b78f5370a8f0a3af89c9230",
            "ff4512e6c39c948761b2a103c6785310be721eb5aee485f3b205c01601b85471",
        ),
        (
            "conversation_executor",
            &plain,
            "eef2bebb4149f5e10442beedf6745db0f433a201ad57ef464cf8a131a9ae28b7",
            "9419bbcf924832635b52f7b8d834980a646c089695c430a13d82a07af2a0a373",
        ),
        (
            "conversation_executor",
            &rich,
            "58d8f48e9cfb30b0f08b7607655a32230ff6baae2317190b7c4dc2c3219064b0",
            "b8b2e3458971d74e64678ca2fa5ccda4fc42156f0424892adbd8763c74ec4379",
        ),
        (
            "voice_executor",
            &plain,
            "cb3111d6127bab908509d8b2aba4a2e6fc4944f704db7d79d3cd7395c195e6f4",
            "9419bbcf924832635b52f7b8d834980a646c089695c430a13d82a07af2a0a373",
        ),
        (
            "voice_executor",
            &rich,
            "e28dd12f48b970dbabbbab449cdbc61b71f1437f59a4abdf1b43c4af97bcc4b0",
            "b8b2e3458971d74e64678ca2fa5ccda4fc42156f0424892adbd8763c74ec4379",
        ),
    ] {
        let preview =
            executor::resolve(key, json!({}), json!({}), item, "Custom", "Policy").unwrap();
        assert_eq!(digest(&preview["system_prompt"]), system, "{key}");
        assert_eq!(digest(&preview["candidate_prompt"]), candidate, "{key}");
        assert_eq!(
            preview["system_tree"]["children"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["text"],
            "Custom"
        );
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_preview_resolves_only_readable_dataset_inputs() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPool::connect(&url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let post = |key: &str, id: Uuid, token: &str, data: &Value| {
        client
            .post(format!("{endpoint}/{key}/datasets/{id}/preview"))
            .bearer_auth(token)
            .header("Content-Type", "application/json")
            .body(data.to_string())
            .send()
    };
    let (other, _) = reader(&pool, "PLANNER_EVALUATION_EDIT").await;
    for (key, data) in [
        ("dispatcher", json!({"variable_value":"Route"})),
        ("planner", json!({"variable_value":"Plan"})),
        ("topic_classification", json!({"variable_value":["Hello"]})),
        (
            "memory_extraction",
            json!({"variable_value":["Hello"],"context":{"topic":{"title":"Trip"}}}),
        ),
        ("goal_tracking", json!({"variable_value":{"status":"done"}})),
        (
            "outcome_reflection",
            json!({"variable_value":{"terminal_status":"SUCCESS"}}),
        ),
        (
            "work_analysis",
            json!({"variable_value":{"selected_work":{}}}),
        ),
        ("work_executor", json!({"variable_value":"Read"})),
        ("conversation_executor", json!({"variable_value":"Read"})),
        ("voice_executor", json!({"variable_value":"Read"})),
    ] {
        let id = Uuid::new_v4();
        let config = json!({"system_prompt":"Frozen synthetic prompt"});
        let raw = if key == "planner" {
            json!({"max_leaves":7,"max_nodes":50})
        } else {
            json!({})
        };
        sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name,configuration,parameters,prompt_suffix)
            VALUES($1,$2,$3,$4,$5,$6)")
        .bind(id).bind(key).bind(format!("Synthetic preview {id}")).bind(&config).bind(raw)
        .bind(key.ends_with("_executor").then_some("Frozen suffix")).execute(&pool).await.unwrap();
        let (token, _) = reader(&pool, read_privileges(key).unwrap()[0]).await;
        if key != "planner" {
            assert_eq!(
                post(key, id, &other, &data).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                post("planner", id, &other, &data).await.unwrap().status(),
                StatusCode::NOT_FOUND
            );
        }
        let response = post(key, id, &token, &data).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{key}");
        let preview: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        assert_eq!(preview.as_object().unwrap().len(), 7);
        assert_eq!(preview["configuration"], config);
        assert_eq!(preview["input"]["variable_value"], data["variable_value"]);
        assert!(preview["candidate_prompt"].is_string());
        if key == "planner" {
            assert_eq!(preview["native_input"]["max_leaves"], 7);
            assert_eq!(preview["origins"]["history"], "item");
            assert_eq!(preview["origins"]["max_leaves"], "dataset");
            assert!(preview["parameters"].get("max_nodes").is_none());
            for bad in [
                json!({"variable_value":" "}),
                json!({"variable_value":"x","extra":true}),
                json!({"variable_value":"x","context":{"max_depth":6}}),
            ] {
                assert_eq!(
                    post(key, id, &token, &bad).await.unwrap().status(),
                    StatusCode::UNPROCESSABLE_ENTITY
                );
            }
        }
        if key.ends_with("_executor") {
            assert!(
                preview["system_prompt"]
                    .as_str()
                    .unwrap()
                    .ends_with("Frozen suffix")
            );
        }
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM lab_evaluation_cases WHERE dataset_id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 0);
    }
    shutdown.cancel();
    task.await.unwrap();
}

#[test]
fn preview_keeps_editable_topic_input_and_renders_only_local_file_references() {
    let id = Uuid::new_v4();
    let item = json!({"variable_value":["Hi"],"context":{
        "initial_topic":{"title":" Topic ","keywords":[" one ","one",""]},
        "message_context":[{"service_code":"chat","room_external_id":"archive room","file_ids":[id,"provider-key"],
            "attachments":[{"size_bytes":"12","mime_type":"text/plain"},{"name":"ignored"}]}]}});
    let result = super::resolve(
        "topic_classification",
        json!({"system_prompt":"Test"}),
        json!({}),
        &item,
    )
    .unwrap();
    assert_eq!(result["input"], item);
    let native = &result["native_input"];
    assert_eq!(
        native["initial_topic"],
        json!({"title":"Topic","keywords":["one"],"description":""})
    );
    assert_eq!(native["messages"][0]["file_ids"], json!([id]));
    assert_eq!(
        native["messages"][0]["attachments"],
        json!([{"id":id,"uri":format!("chat://archive%20room/{id}"),"name":"","mime":"text/plain","kind":"other","size":12}])
    );
    assert_eq!(
        &serde_json::from_str::<Value>(result["candidate_prompt"].as_str().unwrap()).unwrap(),
        native
    );
}

#[test]
fn dispatcher_requires_standard_effort_only_when_rendering_the_harness_prompt() {
    let item = json!({"variable_value":"Route"});
    for efforts in [json!([]), json!(["high"])] {
        let raw = json!({"pipeline_policy":{"execution_efforts":efforts}});
        let (_, native) = super::inputs("dispatcher", raw.clone(), &item).unwrap();
        assert_eq!(native["pipeline_policy"]["execution_efforts"], efforts);
        assert!(super::resolve("dispatcher", json!({"system_prompt":"Test"}), raw, &item).is_err());
    }
}

#[test]
fn preview_migrates_numeric_topic_references_without_changing_the_editor_input() {
    let mut item = json!({"variable_value":["hello"],"context":{"message_context":[{"id":42,"sender":{"agent_id":"7","id":97,"display_name":"Sam"}}]}});
    let (input, native) = super::inputs("topic_classification", json!({}), &item).unwrap();
    assert_eq!(
        input["context"]["message_context"],
        item["context"]["message_context"]
    );
    let message = &native["messages"][0];
    assert_eq!(message["external_message_id"], "42");
    assert_eq!(message["sender_external_id"], "97");
    assert_eq!(message["sender_agent_id"], 7);
    assert_eq!(message["sender_is_ai"], true);
    item["context"]["message_context"][0]["sender"]["agent_id"] = json!("broken");
    assert!(super::inputs("topic_classification", json!({}), &item).is_err());
}

#[test]
fn preview_memory_source_dates_and_calendar_anchors_must_be_real() {
    let resolve = |time: &str, anchor: Value| {
        let item = json!({"variable_value":["hello"],"context":{"topic":{"title":"Trip"},"speaker_context":[{"occurred_at":time}]}});
        let params = json!({"existing_memories":[{"id":"sample","title":"Sample","content":"Sample","temporal":anchor}]});
        super::resolve(
            "memory_extraction",
            json!({"system_prompt":"Test"}),
            params,
            &item,
        )
    };
    let time = "2026-03-08T00:01:02+00:00";
    let resolved = resolve(time, json!({"month":2,"day":29})).unwrap();
    let native = &resolved["native_input"];
    assert_eq!(native["current"][0]["occurred_at"], "2026-03-08T00:01:02Z");
    assert_eq!(
        native["existing_memories"][0]["temporal"],
        json!({"year":null,"month":2,"day":29,"weekday":null,"hour":null,"minute":null})
    );
    assert_eq!(
        &serde_json::from_str::<Value>(resolved["candidate_prompt"].as_str().unwrap()).unwrap(),
        native
    );
    assert!(resolve(time, json!({})).is_err());
    assert!(resolve(time, json!({"month":2,"day":30})).is_err());
    assert!(resolve("2026-02-29T12:00:00Z", Value::Null).is_err());
}
