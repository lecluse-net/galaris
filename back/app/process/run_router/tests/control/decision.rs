use super::*;
use crate::app::llm::{store::InferenceStore, worker};
use axum::{Json, routing::post};
use std::sync::atomic::{AtomicUsize, Ordering};

async fn verify_legacy_prompt(pool: &PgPool, store: &InferenceStore, id: Uuid) {
    use crate::app::{llm::process::Decision, process::authorize_decision};
    use sha2::{Digest, Sha256};

    // Reproduce the original attempt representation in a rollback-only
    // transaction. Both representations must reject a changed prompt.
    let request = store.read(id).await.unwrap().request;
    let prompt = request["prompt"].as_str().unwrap();
    let mut tx = pool.begin().await.unwrap();
    let mut owner: Value = sqlx::query_scalar(
        "SELECT authority->'origin_claim' FROM llm_inferences WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    // The authority binds the system prompt separately from the decision.
    let digest = owner.as_object_mut().unwrap().remove("prompt_digest").unwrap();
    let system = request["system_prompt"].as_str().unwrap();
    assert_eq!(digest, hex::encode(Sha256::digest(system.as_bytes())));
    let decision: Decision = serde_json::from_value(owner).unwrap();
    for (legacy, text, valid) in [
        (false, "changed", false),
        (true, prompt, true),
        (true, "changed", false),
    ] {
        let input = if legacy {
            request["process_inputs"].clone()
        } else {
            json!({"process_model_prompt_sha256": "wrong"})
        };
        sqlx::query("UPDATE process_node_attempts SET prompt=$2,input=$3 WHERE id=$1")
            .bind(decision.attempt)
            .bind(legacy.then_some(text))
            .bind(input)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(authorize_decision(&mut tx, &decision, prompt).await.unwrap(), valid);
    }
    tx.rollback().await.unwrap();
}

async fn inspect_gate(
    pool: &PgPool,
    browser: &ControlServer,
    owner: &User,
    run: Uuid,
    inference: Uuid,
) {
    let (node, request, result, input, receipt, prompt): (Uuid, Value, Value, Value, Value, Option<String>) =
        sqlx::query_as(
            "SELECT n.id,i.request,a.result,t.input,t.receipt,t.prompt
             FROM process_node_runs n JOIN process_node_attempts t ON t.node_run_id=n.id
             JOIN llm_inferences i ON n.context->'llm_inference_id'=to_jsonb(i.id)
             JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
             WHERE n.run_id=$1 AND i.id=$2",
        )
        .bind(run)
        .bind(inference)
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(request["run_file"].is_string() && result["run_file"].is_string());
    assert!(request.get("prompt").is_none() && result.get("structured_output").is_none());
    assert!(prompt.is_none() && input.get("amount").is_none() && receipt.get("output").is_none());
    let inspect = || {
        browser.http
            .get(format!("{}/internal/runs/{run}/nodes/{node}", browser.root))
            .bearer_auth(owner.token(&browser.key))
            .send()
    };
    assert_eq!(inspect().await.unwrap().status(), StatusCode::FORBIDDEN);
    sqlx::query(
        "INSERT INTO role_privileges (role_id,privilege_id)
         SELECT $1,id FROM privileges WHERE code='PROCESS_READ'",
    )
    .bind(owner.role)
    .execute(pool)
    .await
    .unwrap();
    let occurrence = inspect().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    let detail = &occurrence["attempts"][0];
    assert_eq!(detail["input"]["amount"]["value"], 12);
    assert!(detail["prompt"].as_str().unwrap().contains("Is the amount positive?"));
    assert_eq!(detail["receipt"]["output"]["decision"]["value"], true);
    assert_eq!(detail["receipt"]["llm_inference_id"], json!(inference));
    assert!(!occurrence.to_string().contains(request["run_file"].as_str().unwrap()));
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_process_model_gate_releases_only_the_current_branch() {
    let pool = disposable_database().await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(&pool, format!("decision-{marker}"), Some("PROCESS_LAUNCH")).await;
    let (agent, definition, _) = seed_definition(&pool, owner.id, &marker).await;
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            async move {
                let prompt = body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|m| m["role"] == "user")
                    .unwrap()["content"]
                    .as_str()
                    .unwrap();
                let contract: Value = serde_json::from_str(
                    prompt
                        .split_once("Process activity contract (JSON):\n")
                        .unwrap()
                        .1,
                )
                .unwrap();
                assert_eq!(contract["input_variables"][0]["typed_value"]["value"], 12);
                assert!(body["tools"].is_null());
                seen.fetch_add(1, Ordering::SeqCst);
                let response = if prompt.contains("Is the amount positive") {
                    assert_eq!(contract["control_result"]["type"], "bool");
                    r#"{"decision":true}"#
                } else if prompt.contains("Increment the amount") {
                    assert_eq!(contract["output_variables"][0]["name"], "amount");
                    r#"{"output":{"amount":13}}"#
                } else {
                    r#"{"output":{"amount":14,"unexpected":true}}"#
                };
                worker::tests::stream_answer("synthetic-structured", response)
            }
        }),
    );
    let app=app.route("/api/alpha/decisions",post(|Json(body):Json<Value>|async move{
        use axum::response::IntoResponse;
        if body["model"]=="synthetic-offline" {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        let fallback=body["model"]=="synthetic-backup";
        assert!(fallback||body["model"]=="synthetic-gate-decision");
        let state = body["state"].as_str().unwrap();
        if state.contains("Classify the amount") {
            assert!(state.contains("amount") && state.contains("12"));
            let choices = &body["questions"]["decision"]["criteria"];
            assert_eq!(choices["case_Positive"], "Above twenty");
            assert_eq!(choices["case_Medium"], "Between ten and twenty");
            assert!(choices["otherwise"].is_string());
            assert_eq!(choices.as_object().unwrap().len(), 3);
            let choice = if state.contains("invalid answer") {
                "case_Unknown"
            } else if state.contains("no match") {
                "otherwise"
            } else {
                "case_Medium"
            };
            return Json(json!({"model":body["model"],"id":"case-gate",
                "answers":{"decision":{"choice":choice}},
                "usage":{"input_tokens":8,"output_tokens":2,"cost":0.02}})).into_response();
        }
        assert!(state.contains("Is the amount positive?"));
        assert_eq!(body["questions"]["decision"]["criteria"].as_object().unwrap().len(),2);
        let choice=if fallback{"false"}else{"true"};
        Json(json!({"model":body["model"],"id":"specialist-gate",
            "answers":{"decision":{"choice":choice,"probabilities":{"true":0.5,"false":0.5},"confidence":0.5}},
            "usage":{"input_tokens":8,"output_tokens":2,"cost":0.02}})).into_response()
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let model:i32=sqlx::query_scalar("WITH provider AS (
        INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
        VALUES($1,'openai_compatible',$2,'synthetic-key',1,true) RETURNING id)
        INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        SELECT id,$1,'synthetic-structured','Synthetic decision',1000,2000 FROM provider RETURNING id")
        .bind(format!("gate-{marker}")).bind(&endpoint).fetch_one(&pool).await.unwrap();
    let xml=r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:g="https://galaris.ai/bpmn/v1">
        <process id="Process" isExecutable="true">
        <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"galaris",
        "variables":[{"name":"amount","type":"int","nullable":false,"default":{"type":"int","value":12}}]}</g:workflow></extensionElements>
        <startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables><g:config>{}</g:config></extensionElements></startEvent>
        <exclusiveGateway id="Gate"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables>
        <g:config>{"mode":"ai","ai_mode":"llm","llm_id":MODEL,"prompt":"Is the amount positive?"}</g:config></extensionElements></exclusiveGateway>
        <endEvent id="Yes"><extensionElements><g:variables>{"inputs":[],"outputs":["amount"]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
        <endEvent id="No"><extensionElements><g:variables>{"inputs":[],"outputs":[]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
        <sequenceFlow id="Review" sourceRef="Start" targetRef="Gate"/>
        <sequenceFlow id="Positive" sourceRef="Gate" targetRef="Yes"><conditionExpression>decision</conditionExpression></sequenceFlow>
        <sequenceFlow id="Negative" sourceRef="Gate" targetRef="No"/>
        </process></definitions>"#.replace(":MODEL",&format!(":{model}"));
    let parsed = crate::app::process::execution_plan::Plan::compile(&xml)
        .unwrap()
        .0;
    assert!(!parsed.is_local());
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition)
        .bind(&xml)
        .execute(&pool)
        .await
        .unwrap();
    let launch = || async {
        let mut tx = pool.begin().await.unwrap();
        let run = admit_calendar(&mut tx, agent, definition, Uuid::new_v4(), false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        for _ in 0..3 {
            assert!(scheduled_worker::step(&pool).await.unwrap());
        }
        let id:Uuid=sqlx::query_scalar("SELECT (context->>'llm_inference_id')::uuid FROM process_node_runs WHERE run_id=$1 AND node_key='Gate'")
        .bind(run).fetch_one(&pool).await.unwrap();
        (run, id)
    };
    let store = InferenceStore::new(pool.clone());
    let (run, id) = launch().await;
    Box::pin(verify_legacy_prompt(&pool, &store, id)).await;
    assert!(!store.can_access(id, Some(owner.id), None).await.unwrap());
    for _ in 0..2 {
        worker::execute(id, &store, &pool, None, &CancellationToken::new())
            .await
            .unwrap();
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
    for _ in 0..2 {
        assert!(scheduled_worker::step(&pool).await.unwrap());
    }
    let result: Value =
        sqlx::query_scalar("SELECT output FROM process_runs WHERE id=$1 AND status='success'")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(result["amount"]["value"], 12);
    let calls:i64=sqlx::query_scalar("SELECT count(*) FROM llm_calls WHERE process_run_id=$1 AND total_tokens=10 AND purpose='process.exec'")
        .bind(run).fetch_one(&pool).await.unwrap();
    assert_eq!(calls, 1);
    let browser = ControlServer::start(&pool).await;
    Box::pin(inspect_gate(&pool, &browser, &owner, run, id)).await;
    let (cancelled, pending) = launch().await;
    for _ in 0..2 {
        let response = browser
            .http
            .post(format!("{}/internal/runs/{cancelled}/cancel", browser.root))
            .bearer_auth(owner.token(&browser.key))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    worker::execute(pending, &store, &pool, None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(
        store.read(pending).await.unwrap().status,
        crate::app::llm::store::InferenceState::Stopped
    );
    let (before, _) = xml.split_once("<exclusiveGateway").unwrap();
    let (_, after) = xml.split_once("</exclusiveGateway>").unwrap();
    let (yes, _) = after.split_once("<endEvent id=\"No\"").unwrap();
    let task = before.to_string()
        + r#"<task id="Gate"><extensionElements><g:variables>{"inputs":["amount"],"outputs":["amount"]}</g:variables>
        <g:config>{"ai_mode":"llm","llm_id":MODEL,"prompt":"Increment the amount"}</g:config></extensionElements></task>"#
        + yes
        + r#"
        <sequenceFlow id="Review" sourceRef="Start" targetRef="Gate"/>
        <sequenceFlow id="Positive" sourceRef="Gate" targetRef="Yes"/>
        </process></definitions>"#;
    let task = task.replace(":MODEL", &format!(":{model}"));
    for valid in [true, false] {
        let task = if valid {
            task.clone()
        } else {
            task.replace("Increment the amount", "Return an undeclared output")
        };
        sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
            .bind(definition)
            .bind(task)
            .execute(&pool)
            .await
            .unwrap();
        let (run, pending) = launch().await;
        worker::execute(pending, &store, &pool, None, &CancellationToken::new())
            .await
            .unwrap();
        assert!(scheduled_worker::step(&pool).await.unwrap());
        if valid {
            assert!(scheduled_worker::step(&pool).await.unwrap());
        }
        let (status,data,changes):(String,Value,i64)=sqlx::query_as("SELECT status,data,(SELECT count(*) FROM process_variable_changes WHERE run_id=$1 AND origin='run') FROM process_runs WHERE id=$1")
            .bind(run).fetch_one(&pool).await.unwrap();
        assert_eq!(status, if valid { "success" } else { "error" });
        assert_eq!(data["amount"]["value"], if valid { 13 } else { 12 });
        assert_eq!(changes, if valid { 1 } else { 0 });
    }
    assert_eq!(count.load(Ordering::SeqCst), 3);
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_low_llm_id)
        VALUES($1,$1,now(),now(),$2) RETURNING id",
    )
    .bind(format!("tier-{marker}"))
    .bind(model)
    .fetch_one(&pool)
    .await
    .unwrap();
    let tier = task.replace(
        &format!(r#""llm_id":{model}"#),
        &format!(r#""llm_profile":{{"profile_id":{profile},"model_field":"text_low_llm_id"}}"#),
    );
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition)
        .bind(tier)
        .execute(&pool)
        .await
        .unwrap();
    for changed in [false, true] {
        let (run, pending) = launch().await;
        if changed {
            sqlx::query("UPDATE public.llm_profiles SET text_low_llm_id=NULL WHERE id=$1")
                .bind(profile)
                .execute(&pool)
                .await
                .unwrap();
        }
        worker::execute(pending, &store, &pool, None, &CancellationToken::new())
            .await
            .unwrap();
        assert!(scheduled_worker::step(&pool).await.unwrap());
        if !changed {
            assert!(scheduled_worker::step(&pool).await.unwrap());
        }
        let (status, data): (String, Value) =
            sqlx::query_as("SELECT status,data FROM process_runs WHERE id=$1")
                .bind(run)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(status, if changed { "error" } else { "success" });
        assert_eq!(data["amount"]["value"], if changed { 12 } else { 13 });
        assert_eq!(count.load(Ordering::SeqCst), 4);
    }
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition)
        .bind(&xml)
        .execute(&pool)
        .await
        .unwrap();
    crate::app::llm::fixture_catalog::with_catalog_slot(&pool,"openrouter",async {
        let specialist:i32=sqlx::query_scalar("WITH provider AS (
            INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key)
            VALUES($1,'openrouter','openai_compatible',$2,'synthetic-key') RETURNING id)
            INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
            SELECT id,$1,'synthetic-gate-decision','Synthetic IF','decision','[\"decision\"]' FROM provider RETURNING id")
            .bind(format!("gate-decision-{marker}"))
            .bind(endpoint.replace("/v1","/api/v1")).fetch_one(&pool).await.unwrap();
        let specialized=xml.replace(&format!(r#""llm_id":{model}"#),&format!(r#""llm_id":{specialist}"#));
        sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
            .bind(definition).bind(specialized).execute(&pool).await.unwrap();
        for changed in [false,true]{
            let (run,pending)=launch().await;
            assert!(!store.can_access(pending,Some(owner.id),None).await.unwrap());
            if changed {
                sqlx::query("UPDATE public.llms SET service_capabilities='[\"chat\"]' WHERE id=$1")
                    .bind(specialist).execute(&pool).await.unwrap();
            }
            for _ in 0..2 {
                worker::execute(pending,&store,&pool,None,&CancellationToken::new()).await.unwrap();
            }
            assert!(scheduled_worker::step(&pool).await.unwrap());
            if !changed{assert!(scheduled_worker::step(&pool).await.unwrap());}
            let (status,output):(String,Option<Value>)=sqlx::query_as(
                "SELECT status,output FROM process_runs WHERE id=$1")
                .bind(run).fetch_one(&pool).await.unwrap();
            assert_eq!(status,if changed{"error"}else{"success"});
            if !changed{assert_eq!(output.unwrap()["amount"]["value"],12);}
            let calls:Vec<(i32,i32,f64)>=sqlx::query_as(
                "SELECT llm_id,total_tokens,cost FROM llm_calls WHERE process_run_id=$1")
                .bind(run).fetch_all(&pool).await.unwrap();
            assert_eq!(calls,if changed{vec![]}else{vec![(specialist,10,0.02)]});
            assert_eq!(count.load(Ordering::SeqCst),4,"no silent fallback to Chat");
        }
        let previous:Option<i32>=sqlx::query_scalar("UPDATE public.llm_profiles SET is_default_fallback=false WHERE is_default_fallback RETURNING id")
            .fetch_optional(&pool).await.unwrap();
        let mut selected=vec![];
        for (name,alternate) in [("synthetic-offline",false),("synthetic-backup",true)]{
            let id:i32=sqlx::query_scalar("WITH candidate AS (
                INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
                SELECT llm_provider_id,$1,$2,$2,'decision','[\"decision\"]' FROM llms WHERE id=$3 RETURNING id)
                INSERT INTO llm_profiles(code,label,created_at,updated_at,decision_llm_id,is_default_fallback)
                SELECT $1,$2,now(),now(),id,$4 FROM candidate RETURNING id")
                .bind(format!("{name}-{marker}")).bind(name).bind(specialist).bind(alternate)
                .fetch_one(&pool).await.unwrap();
            selected.push(id);
        }
        let xml=xml.replace(&format!(r#""llm_id":{model}"#),
            &format!(r#""llm_profile":{{"profile_id":{},"model_field":"decision_llm_id"}}"#,selected[0]));
        sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
            .bind(definition).bind(&xml).execute(&pool).await.unwrap();
        let (run,pending)=launch().await;
        for _ in 0..2 {
            worker::execute(pending,&store,&pool,None,&CancellationToken::new()).await.unwrap();
            assert!(scheduled_worker::step(&pool).await.unwrap());
        }
        let nodes:Vec<String>=sqlx::query_scalar("SELECT node_key FROM process_node_runs n
            JOIN process_runs r ON r.id=n.run_id WHERE n.run_id=$1 AND r.status='success' ORDER BY node_key")
            .bind(run).fetch_all(&pool).await.unwrap();
        assert_eq!(nodes,["Gate","No","Start"]);
        let frozen=store.read(pending).await.unwrap();
        let ids:Vec<i32>=sqlx::query_scalar("SELECT decision_llm_id FROM llm_profiles WHERE id=ANY($1) ORDER BY id")
            .bind(&selected).fetch_all(&pool).await.unwrap();
        assert_eq!(frozen.request["llm_id"],ids[0]);
        assert_eq!(frozen.request["fallback_decision_llm_id"],ids[1]);
        assert_eq!(frozen.attempts.len(),1);
        assert!(frozen.attempts[0].result.as_ref().unwrap()["structured_output"]["fallback_reason"].as_str().is_some_and(|s|!s.is_empty()));
        let calls:Vec<(String,String,Option<i32>,f64)>=sqlx::query_as(
            "SELECT requested_model,status,fallback_profile_id,cost FROM llm_calls
             WHERE process_run_id=$1 ORDER BY started_at")
            .bind(run).fetch_all(&pool).await.unwrap();
        assert_eq!(calls,[("synthetic-offline".to_owned(),"failed".to_owned(),None,0.),
             ("synthetic-backup".to_owned(),"completed".to_owned(),Some(selected[1]),0.02)]);
        let cases = xml.replace("Is the amount positive?", "Classify the amount")
            .replace(r#""token_semantics":"galaris""#, r#""token_semantics":"bpmn""#)
            .replace(r#""mode":"ai""#, r#""mode":"ai","case_when":["Positive","Medium"],"prompt_media_type":"text/html""#)
            .replace(">decision<", ">Above twenty<")
            .replace("</process>", r#"<endEvent id="Mid"><extensionElements><g:variables>{"inputs":[],"outputs":[]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
                <sequenceFlow id="Medium" sourceRef="Gate" targetRef="Mid"><conditionExpression>Between ten and twenty</conditionExpression></sequenceFlow></process>"#)
            .replace(&format!("\"profile_id\":{}", selected[0]), &format!("\"profile_id\":{}", selected[1]));
        for (suffix, expected) in [("", Some("Mid")), (" no match", Some("No")), (" invalid answer", None)] {
            let source = cases.replace("Classify the amount", &format!("Classify the amount{suffix}"));
            let graph = crate::app::process::bpmn_linear_compiler::validation::validate(&json!({"xml":source})).unwrap();
            let saved = crate::app::process::bpmn_linear_compiler::validation::authoring::prepare("Process", &graph).unwrap();
            sqlx::query("UPDATE process_definitions SET bpmn_xml=$2 WHERE id=$1")
                .bind(definition).bind(saved).execute(&pool).await.unwrap();
            let (run, pending) = launch().await;
            worker::execute(pending, &store, &pool, None, &CancellationToken::new()).await.unwrap();
            assert!(scheduled_worker::step(&pool).await.unwrap());
            if expected.is_some() {
                assert!(scheduled_worker::step(&pool).await.unwrap());
            }
            let nodes: Vec<String> = sqlx::query_scalar("SELECT node_key FROM process_node_runs n
                JOIN process_runs r ON r.id=n.run_id WHERE n.run_id=$1 AND r.status=$2 ORDER BY admission_order")
                .bind(run).bind(if expected.is_some() { "success" } else { "error" })
                .fetch_all(&pool).await.unwrap();
            assert_eq!(nodes, ["Start", "Gate"].into_iter().chain(expected).collect::<Vec<_>>());
            let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM llm_calls WHERE process_run_id=$1")
                .bind(run).fetch_one(&pool).await.unwrap();
            assert_eq!(calls, 1);
        }
        sqlx::query("UPDATE process_definitions SET bpmn_xml=$2 WHERE id=$1")
            .bind(definition).bind(xml).execute(&pool).await.unwrap();
        let (stale,queued)=launch().await;
        sqlx::query("UPDATE public.llm_profiles SET is_default_fallback=false WHERE id=$1")
            .bind(selected[1]).execute(&pool).await.unwrap();
        sqlx::query("UPDATE public.llm_profiles SET is_default_fallback=true WHERE id=$1")
            .bind(previous).execute(&pool).await.unwrap();
        worker::execute(queued,&store,&pool,None,&CancellationToken::new()).await.unwrap();
        assert!(scheduled_worker::step(&pool).await.unwrap());
        let (status,count_calls):(String,i64)=sqlx::query_as(
            "SELECT status,(SELECT count(*) FROM llm_calls WHERE process_run_id=$1) FROM process_runs WHERE id=$1")
            .bind(stale).fetch_one(&pool).await.unwrap();
        assert_eq!((status.as_str(),count_calls),("error",0));
        assert_eq!(count.load(Ordering::SeqCst),4);
    }).await;
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition)
        .bind(&xml)
        .execute(&pool)
        .await
        .unwrap();
    // A provider receipt may disappear after payment and before resumption.
    // Never choose a branch from a summary or charge again for this attempt.
    let (unreadable, pending) = launch().await;
    worker::execute(pending, &store, &pool, None, &CancellationToken::new())
        .await
        .unwrap();
    let damaged = sqlx::query(
        "UPDATE llm_inference_attempts SET result=jsonb_set(result,'{run_file}',to_jsonb(repeat('0',64)))
         WHERE inference_id=$1 AND status='completed' AND result ? 'run_file'",
    )
    .bind(pending)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(damaged.rows_affected(), 1);
    assert!(scheduled_worker::step(&pool).await.unwrap());
    worker::execute(pending, &store, &pool, None, &CancellationToken::new())
        .await
        .unwrap();
    let (status, released): (String, bool) = sqlx::query_as(
        "SELECT status, EXISTS(SELECT FROM process_node_runs WHERE run_id=$1 AND node_key IN ('Yes','No'))
         FROM process_runs WHERE id=$1",
    )
    .bind(unreadable)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((status.as_str(), released), ("error", false));
    assert_eq!(count.load(Ordering::SeqCst), 5);
    let (revoked, pending) = launch().await;
    sqlx::query("UPDATE public.process_definitions SET archived=true WHERE id=$1")
        .bind(definition)
        .execute(&pool)
        .await
        .unwrap();
    worker::execute(pending, &store, &pool, None, &CancellationToken::new())
        .await
        .unwrap();
    assert!(scheduled_worker::step(&pool).await.unwrap());
    let failed: String = sqlx::query_scalar("SELECT status FROM process_runs WHERE id=$1")
        .bind(revoked)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(failed, "error");
    assert_eq!(count.load(Ordering::SeqCst), 5);
    browser.close().await;
    server.abort();
}
