use super::*;
use crate::app::lab::routes::tests::{reader, serve};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_import_execution_checks_source_scope_and_stale_confirmations()
-> Result<(), Box<dyn std::error::Error>> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (editor, assignment) = reader(&pool, "WORK_EXECUTOR_EVALUATION_EDIT").await;
    let (other, peer) = reader(&pool, "WORK_EXECUTOR_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "WORK_EXECUTOR_EVALUATION_ACCESS").await;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p
        WHERE a.id IN ($1,$2) AND p.code IN ('CONVERSATION_EXECUTOR_EVALUATION_EDIT','VOICE_EXECUTOR_EVALUATION_EDIT')")
        .bind(assignment).bind(peer).execute(&pool).await?;
    let [work, turn, voice, room, audio] = std::array::from_fn(|_| Uuid::new_v4());
    let agent:i32=sqlx::query_scalar("WITH t AS (INSERT INTO titles(label,gender) VALUES('Synthetic','X') RETURNING id)
        INSERT INTO agents(user_id,title_id,code,first_name,last_name)
        SELECT a.user_id,t.id,$2,'Lab','Fixture' FROM assignments a CROSS JOIN t WHERE a.id=$1 RETURNING id")
        .bind(assignment).bind(format!("trace-{}",work.simple())).fetch_one(&pool).await?;
    let result = json!({"prompt":"Prepare sample","result":"Done","messages":[{"type":"tool","tool_name":"work_get","tool_arguments":{"work_id":"sample"}}],"checkpoint":"private"});
    sqlx::query(
        "INSERT INTO work(id,label,objective,status,agent_id,data,execution_result,ai,cost)
        VALUES($1,'Fixture','Fallback','SUCCESS',$2,'{\"language\":\"fr\"}',$3,true,0)",
    )
    .bind(work)
    .bind(agent)
    .bind(result)
    .execute(&pool)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    sqlx::query("INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
        VALUES($1,$3,'text','Text fixture','direct','text'),($2,$3,'audio','Audio fixture','direct','audio')")
        .bind(room).bind(audio).bind(connection).execute(&pool).await?;
    sqlx::query("WITH r AS (INSERT INTO conversation_rounds(id,room_id,status) VALUES($1,$2,'SUCCEEDED') RETURNING id),
        m AS (INSERT INTO messenger_messages(id,connection_id,platform,remote_message_id,direction,messenger_room_id,text)
        VALUES(gen_random_uuid(),$3,'internal','fixture','inbound',$2,'Sample request') RETURNING id)
        INSERT INTO conversation_round_messages(round_id,message_id,role,sequence) SELECT r.id,m.id,'input',1 FROM r,m")
        .bind(turn).bind(room).bind(connection).execute(&pool).await?;
    sqlx::query(
        "WITH s AS (INSERT INTO voice_sessions(id,messenger_room_id,status,started_at,finished_at)
        VALUES(gen_random_uuid(),$1,'COMPLETED',now(),now()) RETURNING id)
        INSERT INTO conversation_rounds(id,room_id,voice_session_id,sequence,status)
        SELECT $2,$1,id,2,'INTERRUPTED' FROM s",
    )
    .bind(audio)
    .bind(voice)
    .execute(&pool)
    .await?;
    let (base, shutdown, server) = serve(&pool).await;
    let client = reqwest::Client::builder().no_proxy().build()?;
    for (key, source, kind) in [
        ("work_executor", work, "work"),
        ("conversation_executor", turn, "conversation"),
        ("voice_executor", voice, "voice"),
    ] {
        let dataset = Uuid::new_v4();
        sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,$2,$3)")
            .bind(dataset)
            .bind(key)
            .bind(format!("Capture {dataset}"))
            .execute(&pool)
            .await?;
        let url = format!("{base}/{key}/datasets/{dataset}/cases/from-execution");
        let post = |token: &str, input: &Value| client.post(&url).bearer_auth(token).json(input);
        let mut input = json!({"source_id":source});
        assert_eq!(
            post(&other, &input).send().await?.status(),
            StatusCode::NOT_FOUND
        );
        if key == "work_executor" {
            assert_eq!(
                post(&viewer, &input).send().await?.status(),
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                post(&editor, &json!({"source_id":source,"agent_id":agent}))
                    .send()
                    .await?
                    .status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
        let conflict = post(&editor, &input).send().await?;
        let status = conflict.status();
        let body: Value = conflict.json().await?;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["detail"]["code"], "dataset_parameters_mismatch");
        input["confirmation_token"] = body["detail"]["confirmation_token"].clone();
        if key == "work_executor" {
            sqlx::query("UPDATE lab_evaluation_datasets SET revision=revision+1 WHERE id=$1")
                .bind(dataset)
                .execute(&pool)
                .await?;
            let stale = post(&editor, &input).send().await?;
            assert_eq!(stale.status(), StatusCode::CONFLICT);
            let fresh: Value = stale.json().await?;
            assert_ne!(
                input["confirmation_token"],
                fresh["detail"]["confirmation_token"]
            );
            input["confirmation_token"] = fresh["detail"]["confirmation_token"].clone();
        }
        let saved = post(&editor, &input).send().await?;
        assert_eq!(saved.status(), StatusCode::CREATED);
        let case: Value = saved.json().await?;
        assert_eq!(case["reference"]["source_kind"], kind);
        assert_eq!(case["reference"]["source_id"], json!(source));
        assert_eq!(case["readiness"], "draft");
        if key == "work_executor" {
            assert_eq!(case["source_work_id"], json!(work));
            assert_eq!(case["input_data"]["variable_value"], "Prepare sample");
            assert_eq!(case["expected_output"]["action"], "read_status");
            assert!(
                case["source_capture"]["source"]["work"]["execution_result"]
                    .get("checkpoint")
                    .is_none()
            );
        } else if key == "voice_executor" {
            assert_eq!(case["name"], "Voice turn 2");
            assert_eq!(case["source_capture"]["fidelity"], "partial");
            assert_eq!(
                case["source_capture"]["missing_input_fields"],
                json!(["message"])
            );
        } else {
            assert_eq!(case["input_data"]["variable_value"], "Sample request");
            assert_eq!(case["source_capture"]["source"]["round"]["id"], json!(turn));
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM lab_evaluation_cases WHERE dataset_id=$1"
            )
            .bind(dataset)
            .fetch_one(&pool)
            .await?,
            1
        );

        // Candidate discovery uses historical LLM calls, even when import
        // from the execution above can recover a trace without those calls.
        let call = Uuid::new_v4();
        let prompt = format!("{{\"message\":  \"Synthetic request {call}\"}}");
        let output = match kind {
            "work" => json!({"action":"reply"}),
            "conversation" => json!([{"action":"reply"}]),
            _ => json!({"response":"Synthetic answer"}),
        };
        let work_link = (kind == "work").then_some(work);
        sqlx::query(
            "INSERT INTO llm_calls(id,agent_id,work_id,conversation_round_id,
                started_at,created_at,updated_at,status,provider_name,effective_model,requested_model,
                stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,
                usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
                reasoning_tokens,duration)
             VALUES($1,$2,$3,$4,now(),now(),now(),'completed','Synthetic','effective','requested',
                false,'[]',$5,$6,$7,'private synthetic reasoning',$8,'{}',0,0,0,0,0,0,0)",
        )
        .bind(call)
        .bind((kind == "voice").then_some(agent))
        .bind(work_link)
        .bind((kind == "conversation").then_some(turn))
        .bind(&prompt)
        .bind(format!("Synthetic GALARIS.SYSTEM-PROMPT/V1:{kind}"))
        .bind(if kind == "voice" { String::new() } else { output.to_string() })
        .bind(if kind == "voice" { json!([{"arguments":output}]) } else { json!([]) })
        .execute(&pool)
        .await?;
        let url = format!("{base}/{key}/candidates?search={call}&limit=1");
        let candidates = |token: &str| client.get(&url).bearer_auth(token).send();
        let denied = candidates(&viewer).await?;
        if kind == "work" {
            assert_eq!(denied.status(), StatusCode::OK);
            assert_eq!(denied.json::<Value>().await?, json!([]));
        } else {
            assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        }
        let outside = candidates(&other).await?;
        assert_eq!(outside.status(), StatusCode::OK);
        assert_eq!(outside.json::<Value>().await?, json!([]));
        let response = candidates(&editor).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let list = response.json::<Value>().await?;
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["source_kind"], "llm_call");
        assert_eq!(list[0]["source_id"], json!(call));
        assert_eq!(list[0]["call_id"], json!(call));
        assert_eq!(list[0]["work_id"], json!(work_link));
        assert_eq!(list[0]["model"], "effective");
        assert_eq!(list[0]["input_preview"], prompt.replace("  ", " "));
        assert!(!list.to_string().contains("private synthetic reasoning"));
        sqlx::query("UPDATE llm_calls SET response_text=$2 WHERE id=$1")
            .bind(call)
            .bind(json!({"outcome_checks":"invalid"}).to_string())
            .execute(&pool)
            .await?;
        assert_eq!(candidates(&editor).await?.json::<Value>().await?, json!([]));
    }
    shutdown.cancel();
    server.await?;
    Ok(())
}
