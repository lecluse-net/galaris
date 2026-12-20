use super::*;
use crate::app::lab::catalogue::REGISTRY;
use sqlx::Connection;
use uuid::Uuid;

#[test]
fn dispatcher_freezes_nested_parameters_without_replacing_legacy_null_prompts() {
    let mut dataset = json!({
        "mechanism":"dispatcher","purpose":"work",
        "configuration":{"system_prompt":"Synthetic instructions"},
        "parameters":{"pipeline_policy":{"use_planner":false},"agent_id":17}
    });
    let snapshot = common("dispatcher", &dataset).unwrap();
    dataset["configuration"] = json!({});
    dataset["parameters"]["agent_id"] = json!(18);
    assert_eq!(snapshot["system_prompt"], "Synthetic instructions");
    assert_eq!(snapshot["parameters"]["agent_id"], 17);
    assert_eq!(
        snapshot["parameters"]["pipeline_policy"]["use_planner"],
        false
    );
    assert_eq!(
        snapshot["parameters"]["pipeline_policy"]["execution_efforts"],
        json!(["standard", "high"])
    );
    assert_eq!(snapshot["contract"]["variable_name"], "request");
    assert!(
        snapshot["rubric"]["dimensions"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
    );
    assert!(snapshot.get("algorithm").is_none());
    assert!(common("dispatcher", &dataset).unwrap()["system_prompt"].is_null());
    dataset["parameters"]["effort"] = json!("invalid");
    assert!(common("dispatcher", &dataset).is_err());
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_dispatcher_freezes_distinct_candidate_and_judge_profile_settings()
-> Result<(), Box<dyn std::error::Error>> {
    let mut db =
        PgConnection::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut tx = db.begin().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await?,
        "rust_test"
    );
    let key = Uuid::new_v4();
    let active: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,text_low_reasoning_effort,text_high_reasoning_effort,text_ultra_low_reasoning_effort)
         VALUES($1,'Synthetic default',now(),now(),'medium','high','low') RETURNING id"
    ).bind(format!("default-{key}")).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO params(name,value) VALUES('llm_profile_id',$1)
         ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .bind(active.to_string())
    .execute(&mut *tx)
    .await?;
    let agent: i32 = sqlx::query_scalar(
        "WITH owner AS (
             INSERT INTO users(email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id
         ), title AS (
             INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id
         ), custom AS (
             INSERT INTO llm_profiles(code,label,created_at,updated_at)
             VALUES($2,'Synthetic agent',now(),now()) RETURNING id
         )
         INSERT INTO agents(code,user_id,title_id,first_name,last_name,profile_id)
         SELECT $2,owner.id,title.id,'Synthetic','Dispatcher',custom.id FROM owner,title,custom
         RETURNING id",
    )
    .bind(format!("{key}@example.invalid"))
    .bind(format!("agent-{key}"))
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(
        reasoning_effort(&mut tx, "dispatcher", None)
            .await
            .unwrap()
            .as_deref(),
        Some("medium")
    );
    assert_eq!(
        reasoning_effort(&mut tx, "dispatcher", Some(agent))
            .await
            .unwrap(),
        None
    );
    sqlx::query(
        "UPDATE llm_profiles SET text_low_reasoning_effort='minimal'
         WHERE id=(SELECT profile_id FROM agents WHERE id=$1)",
    )
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    let selected = reasoning_effort(&mut tx, "dispatcher", Some(agent))
        .await
        .unwrap();
    let judge = profile(&mut tx).await.unwrap();
    for (mechanism, expected) in [
        ("topic_classification", "low"),
        ("memory_extraction", "low"),
        ("planner", "high"),
        ("goal_tracking", "high"),
        ("conversation_executor", "high"),
    ] {
        assert_eq!(
            reasoning_effort(&mut tx, mechanism, Some(agent))
                .await
                .unwrap()
                .as_deref(),
            Some(expected)
        );
    }
    sqlx::query("UPDATE agents SET profile_id=NULL WHERE id=$1")
        .bind(agent)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        reasoning_effort(&mut tx, "dispatcher", Some(agent))
            .await
            .unwrap()
            .as_deref(),
        Some("medium")
    );
    assert_eq!(selected.as_deref(), Some("low"));
    assert_eq!(judge, (None, json!("high")));
    tx.rollback().await?;
    Ok(())
}

#[test]
fn benchmark_descriptors_keep_independent_judge_and_candidate_versions() {
    let editor = json!(catalogue::EDITOR.as_slice());
    assert_eq!(editor.as_array().unwrap().len(), REGISTRY.len());
    for (index, entry) in REGISTRY.iter().enumerate() {
        let mut expected = entry.as_object().unwrap().clone();
        for private in ["output_schema", "output_example", "rubric"] {
            expected.remove(private);
        }
        assert_eq!(editor[index], Value::Object(expected));
        let mechanism = entry["key"].as_str().unwrap();
        let dataset = json!({"mechanism":mechanism,"parameters":{},"purpose":"work"});
        let value = common(mechanism, &dataset).unwrap();
        assert_eq!(value["contract"]["key"], mechanism);
        assert_eq!(value["parameters"], value["contract"]["parameter_defaults"]);
        if mechanism != "dispatcher" {
            assert_eq!(
                score_version(mechanism),
                value["rubric"]["version"].as_str()
            );
            assert_eq!(value["algorithm"]["rubric"], value["rubric"]);
        }
        if mechanism == "memory_extraction" {
            assert_eq!(value.pointer("/contract/variable_schema/oneOf/1/properties/work_trace/additionalProperties/$ref").unwrap(), "#/$defs/JsonValue");
        }
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_run_freezes_catalogue_prompts_and_executor_provenance()
-> Result<(), Box<dyn std::error::Error>> {
    let mut db =
        PgConnection::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut tx = db.begin().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await?,
        "rust_test"
    );
    sqlx::query(
        "INSERT INTO params(name,value) VALUES
            ('ai.galaris-operating-prompt',' Synthetic operating '),
            ('ai.voice-executor-system-prompt',' Synthetic voice '),
            ('ai.conversation-action-policy',' Synthetic action policy ')
         ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .execute(&mut *tx)
    .await?;
    for entry in REGISTRY.iter() {
        let mechanism = entry["key"].as_str().unwrap();
        let mut dataset = json!({"mechanism":mechanism,"id":Uuid::new_v4(),"name":"Synthetic",
            "parameters":{},"purpose":"work","revision":8,"configuration":{}});
        let fallback = snapshot(&mut tx, mechanism, &dataset).await.unwrap();
        match mechanism {
            "topic_classification" => {
                dataset["configuration"] = json!({
                    "prompts":{"continuity_system_prompt":" Continuity ","resolution_system_prompt":" Resolution "},
                    "topics":[{"title":"Example","keywords":[" report ","report"]}]
                });
                let frozen = snapshot(&mut tx, mechanism, &dataset).await.unwrap();
                assert_eq!(
                    frozen["topic_configuration"]["topics"][0]["keywords"],
                    json!(["report"])
                );
                assert_eq!(
                    frozen["topic_configuration"]["prompts"]["resolution_system_prompt"],
                    "Resolution"
                );
                assert_eq!(frozen["dataset_revision"], 8);
            }
            "memory_extraction" | "planner" => {
                let key = format!("{mechanism}_configuration");
                dataset["configuration"] = json!({"system_prompt":" Frozen prompt "});
                let frozen = snapshot(&mut tx, mechanism, &dataset).await.unwrap();
                assert_eq!(frozen[&key]["system_prompt"], "Frozen prompt");
                assert!(fallback[&key]["system_prompt"].is_string());
                assert_eq!(frozen["dataset_id"], dataset["id"]);
                if mechanism == "memory_extraction" {
                    assert_eq!(frozen[&key]["ranking_limit"], 10);
                }
            }
            key if key.ends_with("_executor") => {
                assert_eq!(fallback["prompt_source"], "production_param_fallback");
                dataset["prompt_suffix"] = json!("  Evidence 🧪  ");
                let frozen = snapshot(&mut tx, mechanism, &dataset).await.unwrap();
                assert_eq!(frozen["prompt_source"], "dataset");
                assert_eq!(frozen["prompt_suffix"], "Evidence 🧪");
                assert_eq!(frozen["prompt_dataset_revision"], 8);
                assert_eq!(
                    frozen["prompt_suffix_sha256"],
                    hex::encode(Sha256::digest("Evidence 🧪".as_bytes()))
                );
                if mechanism == "work_executor" {
                    assert_eq!(frozen["conversation_action_policy"], "");
                } else {
                    assert_eq!(frozen["conversation_action_policy"], "Synthetic action policy");
                }
                if mechanism == "voice_executor" {
                    assert_eq!(fallback["prompt_suffix"], "Synthetic operating\n\nSynthetic voice");
                }
            }
            "dispatcher" => assert!(fallback["system_prompt"].is_null()),
            _ => assert!(fallback["system_prompt"].is_string()),
        }
    }
    tx.rollback().await?;
    Ok(())
}
