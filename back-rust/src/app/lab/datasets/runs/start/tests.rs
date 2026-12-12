use super::*;
use crate::app::lab::routes::tests::{reader, serve};
use serde_json::json;
use sqlx::PgPool;

async fn fixture(pool: &PgPool, mechanism: &str) -> (Uuid, i32, i32) {
    let dataset = Uuid::new_v4();
    let (parameters, configuration) = if mechanism == "dispatcher" {
        (
            json!({"label":"Service","data":{"text":"stale","origin":"fixture"},"forced_route":"EXEC"}),
            json!({"system_prompt":"Select the appropriate route."}),
        )
    } else {
        (json!({}), json!({}))
    };
    sqlx::query(
        "INSERT INTO public.lab_evaluation_datasets(id,mechanism,name,parameters,configuration)
         VALUES($1,$2,$3,$4,$5)",
    )
    .bind(dataset)
    .bind(mechanism)
    .bind(format!("Synthetic {mechanism} {dataset}"))
    .bind(parameters)
    .bind(configuration)
    .execute(pool)
    .await
    .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,api_key,is_active)
         VALUES($1,'https://provider.invalid/v1','synthetic-private',true) RETURNING id",
    )
    .bind(format!("Synthetic benchmark {dataset}"))
    .fetch_one(pool)
    .await
    .unwrap();
    let model = |name: &str, kind: &str| {
        sqlx::query_scalar::<_,i32>(
        "INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
         VALUES($1,$2,$3,$2,$4,$5) RETURNING id"
    ).bind(provider).bind(format!("{name}-{dataset}")).bind(format!("synthetic/{name}"))
     .bind(kind.to_owned()).bind(json!([kind])).fetch_one(pool)
    };
    let kind = if matches!(mechanism, "dispatcher" | "goal_tracking") {
        "decision"
    } else {
        "chat"
    };
    let candidate = model(kind, kind).await.unwrap();
    let judge = model(if kind == "chat" { "judge" } else { "chat" }, "chat")
        .await
        .unwrap();
    (dataset, candidate, judge)
}

/// Optional interchange with the isolated Python scheduler qualification.
/// Restrict every row to this fixture and omit provider credentials.
async fn export_fixture(pool: &PgPool, run: Uuid, mechanism: &str, profile: Option<Value>) {
    let Some(directory) =
        std::env::var_os("GALARIS_LAB_FIXTURE_EXPORT").filter(|dir| !dir.is_empty())
    else {
        return;
    };
    let mut data: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'run',to_jsonb(r),'dataset',to_jsonb(d),
            'provider',to_jsonb(p)-'api_key'-'management_api_key',
            'llms',(SELECT jsonb_agg(to_jsonb(m) ORDER BY m.id)
                    FROM public.llms m WHERE m.llm_provider_id=p.id
                      AND m.id IN (r.llm_id,r.judge_llm_id,
                           (r.configuration_snapshot->'generation_llm_snapshot'->>'id')::int)),
            'cases',(SELECT jsonb_agg(to_jsonb(c) ORDER BY c.created_at,c.id)
                     FROM public.lab_evaluation_cases c WHERE c.dataset_id=d.id))
         FROM public.lab_evaluation_runs r
         JOIN public.lab_evaluation_datasets d ON d.id=r.dataset_id
         JOIN public.llms l ON l.id=r.llm_id
         JOIN public.llm_providers p ON p.id=l.llm_provider_id
         WHERE r.id=$1 AND p.base_url='https://provider.invalid/v1'",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .unwrap();
    if let Some(profile) = profile {
        data["llm_profile_id"] = profile["id"].clone();
        data["profile"] = profile;
    }
    let json = serde_json::to_string(&data).unwrap();
    assert!(!json.contains("synthetic-private"));
    assert_eq!(data["dataset"]["mechanism"], mechanism);
    let suffix = if data["run"]["configuration_snapshot"]
        .get("generation_llm_snapshot")
        .is_some()
    {
        assert_eq!(data["llms"].as_array().unwrap().len(), 3);
        "-decision"
    } else {
        ""
    };
    let path = std::path::PathBuf::from(directory).join(format!("lab-{mechanism}{suffix}.json"));
    std::fs::write(path, json).unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_dispatcher_start_freezes_each_experiment_for_the_scheduler() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (editor, _) = reader(&pool, "DISPATCHER_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "DISPATCHER_EVALUATION_ACCESS").await;
    let (foreign, _) = reader(&pool, "PLANNER_EVALUATION_EDIT").await;
    let (id, candidate, judge) = fixture(&pool, "dispatcher").await;
    let (base, shutdown, server) = serve(&pool).await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = |token: &str, dataset: Uuid, input: &Value| {
        client
            .post(format!("{base}/dispatcher/datasets/{dataset}/runs"))
            .bearer_auth(token)
            .header("Accept-Language", "fr")
            .json(input)
            .send()
    };
    let body = json!({"llm_id":candidate,"judge_llm_id":judge,"repetitions":2,"max_cost":13.5});
    for denied in [&viewer, &foreign] {
        assert_eq!(
            request(denied, id, &body).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        request(&editor, Uuid::new_v4(), &body)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(&editor, id, &body).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let ids = cases::seed(&mut *pool.acquire().await.unwrap(), id)
        .await
        .unwrap();
    for (field, invalid) in [
        ("llm_id", json!(-1)),
        ("repetitions", json!(0)),
        ("repetitions", json!(21)),
        ("repetitions", json!(1.5)),
        ("max_cost", json!("NaN")),
        ("max_cost", json!(0)),
    ] {
        let mut bad = body.clone();
        bad[field] = invalid;
        assert_eq!(
            request(&editor, id, &bad).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{field}"
        );
    }
    for (model, message) in [
        (
            candidate,
            "Le LLM du Lab IA doit prendre en charge la conversation textuelle",
        ),
        (
            -1,
            "Configurez d’abord le modèle d’analyse du Lab IA dans Fournisseurs & modèles",
        ),
    ] {
        let mut bad = body.clone();
        bad["judge_llm_id"] = json!(model);
        let response = request(&editor, id, &bad).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response.json::<Value>().await.unwrap()["detail"], message);
    }
    let (first, second) = tokio::join!(request(&editor, id, &body), request(&editor, id, &body));
    let mut runs = Vec::new();
    for response in [first.unwrap(), second.unwrap()] {
        let status = response.status();
        let data: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::ACCEPTED, "{data}");
        assert_eq!(data["status"], "queued");
        assert_eq!(data["phase"], "execution");
        assert_eq!(data["score_version"], "dispatcher-score:v1");
        assert_eq!(data["repetitions"], 2);
        assert_eq!(data["total_cases"], 4);
        assert_eq!(data["max_cost"], 13.5);
        assert_eq!(data["llm_snapshot"]["id"], candidate);
        assert_eq!(data["judge_llm_snapshot"]["id"], judge);
        assert!(data.get("case_snapshots").is_none());
        assert!(data.get("lease_token").is_none());
        assert!(!data.to_string().contains("synthetic-private"));
        let config = &data["configuration_snapshot"];
        assert_eq!(config["parameters"]["label"], "Service");
        assert_eq!(config["system_prompt"], "Select the appropriate route.");
        assert_eq!(config["contract"]["variable_name"], "request");
        for key in ["candidate", "judge", "context", "corpus"] {
            assert_eq!(config["fingerprints"][key].as_str().unwrap().len(), 64);
        }
        runs.push(Uuid::parse_str(data["id"].as_str().unwrap()).unwrap());
    }
    assert_ne!(runs[0], runs[1]);
    export_fixture(&pool, runs[0], "dispatcher", None).await;
    // Changes to the live corpus and its parameters must not alter queued work.
    sqlx::query("UPDATE public.lab_evaluation_cases SET input_data=$2 WHERE id=$1")
        .bind(ids[0])
        .bind(json!({"variable_value":""}))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        request(&editor, id, &body).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    sqlx::query("UPDATE public.lab_evaluation_datasets SET parameters='{}' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let saved: Vec<Value> = sqlx::query_scalar(
        "SELECT case_snapshots FROM public.lab_evaluation_runs WHERE dataset_id=$1",
    )
    .bind(id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0], saved[1]);
    let cases = saved[0].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for (index, case) in cases.iter().enumerate() {
        assert_eq!(case["id"], json!(ids[index % 2]));
        assert_eq!(case["repetition"], json!(1 + index / 2));
        assert_eq!(case["resolved_input"]["label"], "Service");
        assert_eq!(case["resolved_input"]["data"]["origin"], "fixture");
        assert!(case.get("reasoning_effort").is_some());
    }
    assert_eq!(cases[0]["resolved_input"]["objective"], "First request");
    assert_eq!(cases[0]["resolved_input"]["data"]["text"], "First request");
    assert_eq!(cases[0]["resolved_input"]["messages"], json!([]));
    assert_eq!(
        cases[1]["resolved_input"]["messages"],
        json!([{"text":"Earlier request"}])
    );
    shutdown.cancel();
    server.await.unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_mechanism_starts_freeze_inputs_for_the_scheduler() {
    use crate::app::lab::privileges::read_privileges;
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (base, shutdown, server) = serve(&pool).await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (foreign, _) = reader(&pool, "DISPATCHER_EVALUATION_EDIT").await;
    let mut decision_model = None;
    for mechanism in [
        "goal_tracking",
        "planner",
        "work_analysis",
        "topic_classification",
        "memory_extraction",
        "outcome_reflection",
        "work_executor",
        "conversation_executor",
        "voice_executor",
    ] {
        let (editor, assignment) = reader(&pool, read_privileges(mechanism).unwrap()[1]).await;
        let (dataset, candidate, judge) = fixture(&pool, mechanism).await;
        let case = cases::seed_mechanism(&mut *pool.acquire().await.unwrap(), dataset, mechanism)
            .await
            .unwrap();
        let launch = |token: &str, llm: i32| {
            client
                .post(format!("{base}/{mechanism}/datasets/{dataset}/runs"))
                .bearer_auth(token)
                .json(&json!({"llm_id":llm,"judge_llm_id":judge,"repetitions":2,"max_cost":13.5}))
                .send()
        };
        assert_eq!(
            launch(&foreign, candidate).await.unwrap().status(),
            StatusCode::FORBIDDEN,
            "{mechanism}"
        );
        if mechanism == "goal_tracking" {
            decision_model = Some(candidate);
            assert_eq!(
                launch(&editor, judge).await.unwrap().status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
        } else if mechanism == "planner" {
            assert_eq!(
                launch(&editor, decision_model.unwrap())
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
        let response = launch(&editor, candidate).await.unwrap();
        let status = response.status();
        let data: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::ACCEPTED, "{mechanism} {data}");
        assert_eq!(data["status"], "queued");
        assert_eq!(data["phase"], "execution");
        assert_eq!(data["total_cases"], 2);
        assert_eq!(data["llm_snapshot"]["id"], candidate);
        assert_eq!(data["judge_llm_snapshot"]["id"], judge);
        let config = &data["configuration_snapshot"];
        assert!(config.get("generation_llm_snapshot").is_none());
        assert!(config.get("algorithm").is_some(), "{mechanism}");
        assert!(data["score_version"].is_string());
        assert_eq!(
            data["score_version"], config["rubric"]["version"],
            "{mechanism}"
        );
        let run = Uuid::parse_str(data["id"].as_str().unwrap()).unwrap();
        let saved: Vec<(Uuid, Value, bool)> = sqlx::query_as(
            "SELECT r.id,r.case_snapshots,r.created_by=a.user_id AND r.updated_by=a.user_id
             FROM public.lab_evaluation_runs r JOIN public.assignments a ON a.id=$2
             WHERE r.dataset_id=$1",
        )
        .bind(dataset)
        .bind(assignment)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].0, run);
        assert!(saved[0].2);
        let cases = saved[0].1.as_array().unwrap();
        assert_eq!(cases.len(), 2);
        for (index, snapshot) in cases.iter().enumerate() {
            assert_eq!(snapshot["id"], json!(case));
            assert_eq!(snapshot["repetition"], json!(index + 1));
            assert!(snapshot["resolved_input"].is_object(), "{mechanism}");
            if mechanism.ends_with("_executor") {
                assert!(
                    snapshot["prompts"]["system_markdown"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty())
                );
                assert!(snapshot["prompts"].get("system_tree").is_some());
            }
        }
        export_fixture(&pool, run, mechanism, None).await;
    }
    shutdown.cancel();
    server.await.unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and serialized profile changes"]
async fn postgres_lab_dream_decision_starts_freeze_chat_generation_bindings() {
    use crate::app::lab::privileges::read_privileges;
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (base, shutdown, server) = serve(&pool).await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for mechanism in ["topic_classification", "memory_extraction"] {
        let (editor, _) = reader(&pool, read_privileges(mechanism).unwrap()[1]).await;
        let (dataset, generation, judge) = fixture(&pool, mechanism).await;
        let case = cases::seed_mechanism(&mut *pool.acquire().await.unwrap(), dataset, mechanism)
            .await
            .unwrap();
        if mechanism == "topic_classification" {
            // With no initial topic, the worker can skip the decision entirely.
            sqlx::query("UPDATE public.lab_evaluation_cases SET input_data=$2 WHERE id=$1")
                .bind(case)
                .bind(json!({"variable_value":["How long is the garden open?"],"context":{"initial_topic":{"title":"Synthetic reference"}}}))
                .execute(&pool).await.unwrap();
        }
        let decision:i32 = sqlx::query_scalar(
            r#"INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
               SELECT llm_provider_id,$2,'synthetic/decision',$2,'decision','["decision"]'
               FROM public.llms WHERE id=$1 RETURNING id"#
        ).bind(generation).bind(format!("decision-{dataset}")).fetch_one(&pool).await.unwrap();
        let profile:i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_high_llm_id,
                    text_ultra_low_llm_id,text_ultra_low_reasoning_effort,text_high_reasoning_effort)
             VALUES($1,'Synthetic DREAM',now(),now(),$2,$3,'low','high') RETURNING id"
        ).bind(format!("dream-{dataset}")).bind(judge).bind(decision).fetch_one(&pool).await.unwrap();
        let launch = || {
            client
                .post(format!("{base}/{mechanism}/datasets/{dataset}/runs"))
                .bearer_auth(&editor)
                .json(&json!({"llm_id":decision,"repetitions":2,"max_cost":13.5}))
                .send()
        };
        let previous = sqlx::query_scalar::<_, Option<String>>(
            "SELECT value FROM public.params WHERE name='llm_profile_id'",
        )
        .fetch_optional(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO public.params(name,value) VALUES('llm_profile_id',$1)
                     ON CONFLICT(name) DO UPDATE SET value=excluded.value",
        )
        .bind(profile.to_string())
        .execute(&pool)
        .await
        .unwrap();
        let invalid = launch().await;
        let changed =
            sqlx::query("UPDATE public.llm_profiles SET text_ultra_low_llm_id=$2 WHERE id=$1")
                .bind(profile)
                .bind(generation)
                .execute(&pool)
                .await;
        let accepted = launch().await;
        // Restore the global selection before checking either HTTP response.
        let restored = match previous {
            Some(value) => {
                sqlx::query(
                    "UPDATE public.params SET value=$2 WHERE name='llm_profile_id' AND value=$1",
                )
                .bind(profile.to_string())
                .bind(value)
                .execute(&pool)
                .await
            }
            None => {
                sqlx::query("DELETE FROM public.params WHERE name='llm_profile_id' AND value=$1")
                    .bind(profile.to_string())
                    .execute(&pool)
                    .await
            }
        };
        assert_eq!(restored.unwrap().rows_affected(), 1);
        let selected: Value = sqlx::query_scalar(
            "DELETE FROM public.llm_profiles p WHERE id=$1 RETURNING to_jsonb(p)",
        )
        .bind(profile)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(invalid.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(changed.unwrap().rows_affected(), 1);
        let response = accepted.unwrap();
        let status = response.status();
        let data: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::ACCEPTED, "{mechanism} {data}");
        assert_eq!(data["llm_snapshot"]["id"], decision);
        assert_eq!(data["judge_llm_snapshot"]["id"], judge);
        let config = &data["configuration_snapshot"];
        assert_eq!(config["judge_reasoning_effort"], "high");
        assert_eq!(config["generation_llm_snapshot"]["id"], generation);
        assert_eq!(
            config["generation_llm_snapshot"]["binding"]
                .as_str()
                .unwrap()
                .len(),
            64
        );
        let runs:Vec<(Uuid,Value,Value)> = sqlx::query_as(
            "SELECT id,configuration_snapshot,case_snapshots FROM public.lab_evaluation_runs WHERE dataset_id=$1"
        ).bind(dataset).fetch_all(&pool).await.unwrap();
        assert_eq!(runs.len(), 1);
        let (run, saved, cases) = &runs[0];
        assert_eq!(
            saved["generation_llm_snapshot"],
            config["generation_llm_snapshot"]
        );
        assert_eq!(cases.as_array().unwrap().len(), 2);
        for case in cases.as_array().unwrap() {
            assert_eq!(case["reasoning_effort"], "low");
        }
        export_fixture(&pool, *run, mechanism, Some(selected)).await;
    }
    shutdown.cancel();
    server.await.unwrap();
}
