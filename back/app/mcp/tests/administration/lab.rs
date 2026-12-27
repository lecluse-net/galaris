use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
) -> Result<(), sqlx::Error> {
    let invoke = |name: &str, args: Value| {
        modern(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args}),
        )
    };
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('lab','Lab','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    let lab:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='lab' RETURNING id").bind(agent).fetch_one(pool).await?;
    let catalog = response(invoke("lab_list", json!({})), StatusCode::OK).await;
    assert_eq!(
        catalog["result"]["structuredContent"]["source_access"], false,
        "{catalog}"
    );
    assert_eq!(
        catalog["result"]["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    let objective = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name,parameters,configuration) VALUES($1,'planner','Preview',$2,$3)")
        .bind(objective).bind(json!({"max_depth":2,"max_leaves":7,"can_clarify":false})).bind(json!({"system_prompt":"Synthetic planner"}))
        .execute(pool).await?;
    let preview = response(
        invoke(
            "lab_input_preview",
            json!({"mechanism":"planner","dataset_id":objective,
        "data":{"variable_value":"List options","context":{"history":[{"text":"Request"}]}}}),
        ),
        StatusCode::OK,
    )
    .await;
    let resolved = &preview["result"]["structuredContent"];
    assert_eq!(resolved["origins"]["history"], "item", "{preview}");
    assert_eq!(resolved["origins"]["max_depth"], "dataset");
    assert_eq!(resolved["native_input"]["objective"], "List options");
    let prompt = resolved["system_prompt"].as_str().unwrap();
    assert!(prompt.starts_with("Synthetic planner"));
    for setting in ["max_depth: 2", "max_leaves: 7", "allow_clarification: false"] {
        assert!(prompt.lines().any(|line| line == setting), "{setting}");
    }
    sqlx::query("DELETE FROM lab_evaluation_datasets WHERE id=$1")
        .bind(objective)
        .execute(pool)
        .await?;
    let mechanism = json!({"mechanism":"memory_extraction"});
    let descriptor = response(invoke("lab_get", mechanism.clone()), StatusCode::OK).await;
    assert!(descriptor["result"]["structuredContent"]["output_schema"].is_object());
    let models = response(invoke("lab_models", mechanism.clone()), StatusCode::OK).await;
    assert_eq!(
        models["result"]["structuredContent"]["hybrid_generation"],
        true
    );
    assert!(!models.to_string().contains("api_key"));
    assert_eq!(
        response(
            invoke("lab_get", json!({"mechanism":"unknown"})),
            StatusCode::OK
        )
        .await["result"]["isError"],
        true
    );
    let dataset = Uuid::new_v4();
    let run = Uuid::new_v4();
    let campaign = Uuid::new_v4();
    let result = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,'work_analysis','Fixture')").bind(dataset).execute(pool).await?;
    sqlx::query("INSERT INTO lab_evaluation_cases(id,dataset_id,name,enabled,readiness) SELECT gen_random_uuid(),$1,'Case '||i,true,'ready' FROM generate_series(1,11) i").bind(dataset).execute(pool).await?;
    sqlx::query("INSERT INTO lab_evaluation_runs(id,dataset_id,status) VALUES($1,$2,'completed')")
        .bind(run)
        .bind(dataset)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO lab_evaluation_run_cases(id,run_id,case_snapshot,actual_output,score_details) VALUES($1,$2,'{}','{}','{}')").bind(result).bind(run).execute(pool).await?;
    sqlx::query("INSERT INTO lab_judgment_campaigns(id,run_id) VALUES($1,$2)")
        .bind(campaign)
        .bind(run)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO lab_judgment_results(id,campaign_id,result_id,status,verdict) VALUES(gen_random_uuid(),$1,$2,'completed','pass')").bind(campaign).bind(result).execute(pool).await?;
    let read = |name: &str, mut args: Value| {
        args["mechanism"] = json!("work_analysis");
        invoke(name, args)
    };
    let first = response(
        read(
            "lab_case_list",
            json!({"dataset_id":dataset,"pagination":{"limit":10,"summary_only":true}}),
        ),
        StatusCode::OK,
    )
    .await;
    let page = &first["result"]["structuredContent"];
    assert_eq!(page["next_offset"], 10, "{first}");
    assert!(page["items"][0].get("input_data").is_none());
    let case = page["items"][0]["id"].clone();
    for (name, args, field, expected) in [
        (
            "lab_dataset_get",
            json!({"dataset_id":dataset}),
            "/ready_case_count",
            json!(11),
        ),
        (
            "lab_dataset_list",
            json!({"pagination":{}}),
            "/items/0/id",
            json!(dataset),
        ),
        ("lab_case_get", json!({"case_id":case}), "/id", case),
        (
            "lab_case_list",
            json!({"dataset_id":dataset,"pagination":{"offset":10,"limit":10}}),
            "/items/0/dataset_id",
            json!(dataset),
        ),
        (
            "lab_run_list",
            json!({"dataset_id":dataset,"pagination":{}}),
            "/items/0/id",
            json!(run),
        ),
        (
            "lab_run_get",
            json!({"run_id":run}),
            "/dataset_id",
            json!(dataset),
        ),
        (
            "lab_run_results",
            json!({"run_id":run,"pagination":{}}),
            "/items/0/id",
            json!(result),
        ),
        (
            "lab_campaign_list",
            json!({"run_id":run,"pagination":{}}),
            "/items/0/id",
            json!(campaign),
        ),
        (
            "lab_campaign_get",
            json!({"campaign_id":campaign,"pagination":{}}),
            "/items/0/result_id",
            json!(result),
        ),
    ] {
        let body = response(read(name, args), StatusCode::OK).await;
        assert_eq!(
            body["result"]["structuredContent"].pointer(field),
            Some(&expected),
            "{name} {body}"
        );
    }
    let right = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_evaluation_runs(id,dataset_id,status) VALUES($1,$2,'completed')")
        .bind(right)
        .bind(dataset)
        .execute(pool)
        .await?;
    sqlx::query("UPDATE lab_evaluation_runs SET configuration_snapshot=jsonb_build_object('fingerprints',jsonb_build_object('corpus','fixed','candidate',id)) WHERE id IN ($1,$2)").bind(run).bind(right).execute(pool).await?;
    sqlx::query("INSERT INTO lab_judgment_campaigns(id,run_id) VALUES(gen_random_uuid(),$1)")
        .bind(right)
        .execute(pool)
        .await?;
    let add_case = || {
        sqlx::query("INSERT INTO lab_evaluation_run_cases(id,run_id,case_snapshot,actual_output,score_details) VALUES(gen_random_uuid(),$1,'{\"input_data\":42,\"expected_output\":true}','{}','{}')").bind(right).execute(pool)
    };
    add_case().await?;
    sqlx::query("UPDATE lab_evaluation_run_cases SET case_snapshot='{\"input_data\":42,\"expected_output\":true}', score_percent=CASE WHEN run_id=$1 THEN 100 ELSE 50 END,
        verdict=CASE WHEN run_id=$1 THEN 'pass' ELSE 'fail' END,judge_output=jsonb_build_object('rubric_version',1,'critical_failures',CASE WHEN run_id=$1 THEN '[]'::jsonb ELSE '[1]'::jsonb END)
        WHERE run_id IN ($1,$2)").bind(run).bind(right).execute(pool).await?;
    let compare = |focus: &str| {
        read(
            "lab_run_compare",
            json!({"left_run_id":run,"right_run_id":right,"axis":"model","focus":focus,"pagination":{}}),
        )
    };
    let body = response(compare("critical"), StatusCode::OK).await;
    let report = &body["result"]["structuredContent"];
    assert_eq!(report["comparable"], true, "{body}");
    assert_eq!(report["risks"]["introduced_critical"], 1);
    assert_eq!(report["quality_uncertainty"]["cases"], 1);
    assert_eq!(report["quality_uncertainty"]["mean"].as_f64(), Some(-50.0));
    assert_eq!(report["economics"]["left"]["candidate"]["unknown_calls"], 1);
    assert!(report["economics"]["left"]["candidate"]["total_cost"].is_null());
    assert_eq!(
        report["economics"]["right"]["unavailable_reason"],
        "no_success"
    );
    assert_eq!(report["items"][0]["score_delta"].as_f64(), Some(-50.0));
    assert!(report["items"][0].get("input").is_none());
    add_case().await?;
    let body = response(compare("all"), StatusCode::OK).await;
    let report = &body["result"]["structuredContent"];
    assert_eq!(
        report["blockers"],
        json!(["ambiguous_case_pairing"]),
        "{body}"
    );
    assert_eq!(report["items"][0]["pairing"], "ambiguous");
    assert!(report["summary"]["decreased"].is_null());
    let reverse=response(read("lab_run_compare",json!({"left_run_id":right,"right_run_id":run,"axis":"model","pagination":{"offset":100}})),StatusCode::OK).await;
    assert_eq!(
        reverse["result"]["structuredContent"]["blockers"],
        report["blockers"]
    );
    assert_eq!(reverse["result"]["structuredContent"]["items"], json!([]));
    let defaults = response(read("lab_prompt_defaults", json!({})), StatusCode::OK).await;
    assert!(
        defaults["result"]["structuredContent"]["configuration"]["system_prompt"].is_string(),
        "{defaults}"
    );
    sqlx::query("UPDATE lab_evaluation_run_cases SET case_snapshot=jsonb_build_object('input_data',42) WHERE id=$1").bind(result).execute(pool).await?;
    sqlx::query("UPDATE lab_judgment_campaigns SET configuration=jsonb_build_object('rubric','Synthetic') WHERE id=$1").bind(campaign).execute(pool).await?;
    sqlx::query("UPDATE lab_judgment_results SET output=jsonb_build_object('score',42) WHERE campaign_id=$1").bind(campaign).execute(pool).await?;
    let review = || {
        read(
            "lab_review_get",
            json!({"campaign_id":campaign,"result_id":result}),
        )
    };
    let before = response(review(), StatusCode::OK).await;
    let blind = &before["result"]["structuredContent"];
    assert_eq!(blind["input"], 42, "{before}");
    assert!(blind.get("automatic_judgment").is_none());
    sqlx::query("INSERT INTO lab_agent_reviews(id,agent_id,result_id,campaign_id,assessment,score_percent,verdict) VALUES(gen_random_uuid(),$1,$2,$3,'{}',80,'pass')").bind(agent).bind(result).bind(campaign).execute(pool).await?;
    let after = response(review(), StatusCode::OK).await;
    assert_eq!(
        after["result"]["structuredContent"]["automatic_judgment"]["score"],
        42
    );
    let list = response(
        read(
            "lab_review_list",
            json!({"campaign_id":campaign,"pagination":{}}),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        list["result"]["structuredContent"]["agents"]["items"][0]["agent_id"],
        agent
    );
    assert_eq!(
        list["result"]["structuredContent"]["humans"]["items"],
        json!([])
    );
    let op = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_operations(id,agent_id,input,status,created_at,updated_at) VALUES($1,$2,jsonb_build_object('action','lab_run'),'success',now(),now())").bind(op).bind(agent).execute(pool).await?;
    sqlx::query("INSERT INTO lab_operation_results(id,operation_id,payload) VALUES(gen_random_uuid(),$1,jsonb_build_object('a','é🦀'))").bind(op).execute(pool).await?;
    let slice = || {
        invoke(
            "lab_operation_get",
            json!({"operation_id":op,"offset":7,"length":2}),
        )
    };
    let part = response(slice(), StatusCode::OK).await;
    assert_eq!(
        part["result"]["structuredContent"]["content"], "é🦀",
        "{part}"
    );
    assert_eq!(part["result"]["structuredContent"]["next_offset"], 9);
    sqlx::query("UPDATE lab_operations SET input=jsonb_build_object('action','lab_work_analyze') WHERE id=$1").bind(op).execute(pool).await?;
    assert_eq!(
        response(slice(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("UPDATE lab_evaluation_datasets SET deleted_at=now() WHERE id=$1")
        .bind(dataset)
        .execute(pool)
        .await?;
    let denied = response(
        read(
            "lab_campaign_get",
            json!({"campaign_id":campaign,"pagination":{}}),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(denied["result"]["isError"], true);
    // A previous installation can still have a campaign referencing a legacy Dataset.
    let legacy = Uuid::new_v4();
    let process = Uuid::new_v4();
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'dataset')")
        .bind(legacy)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO datasets(id,title,content,share_id,share_kind,owner_user_id) SELECT $1,'Synthetic Data','{}',$1,'dataset',user_id FROM agents WHERE id=$2").bind(legacy).bind(agent).execute(pool).await?;
    sqlx::query("INSERT INTO lab_process_campaigns(id,owner_agent_id,dataset_id,process_code,title,invocation_key,fingerprint,status) VALUES($1,$2,$3,'sample','Synthetic','test','hash','completed')").bind(process).bind(agent).bind(legacy).execute(pool).await?;
    sqlx::query("INSERT INTO lab_process_cases(id,campaign_id,position,input,evidence) VALUES(gen_random_uuid(),$1,1,'{}',jsonb_build_object('definition_revision',4))").bind(process).execute(pool).await?;
    let probe = || invoke("lab_process_campaign_get", json!({"campaign_id":process}));
    let report = response(probe(), StatusCode::OK).await;
    assert_eq!(
        report["result"]["structuredContent"]["definition_revision"], 4,
        "{report}"
    );
    assert_eq!(
        report["result"]["structuredContent"]["dataset_uri"],
        format!("data://{legacy}")
    );
    sqlx::query("UPDATE lab_process_campaigns SET owner_agent_id=(SELECT id FROM agents WHERE id<>$2 LIMIT 1) WHERE id=$1").bind(process).bind(agent).execute(pool).await?;
    assert_eq!(
        response(probe(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM lab_process_campaigns WHERE id=$1")
        .bind(process)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM datasets WHERE id=$1")
        .bind(legacy)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM share_configs WHERE id=$1")
        .bind(legacy)
        .execute(pool)
        .await?;
    // This admin can inspect the whole installation. Older Work from other
    // scenarios can fill the oldest-first page before our own fixture.
    let source_label = format!("Synthetic source {}", Uuid::new_v4());
    let sources = || {
        invoke(
            "lab_source_list",
            json!({"mechanism":"work_analysis","pagination":{},"search":source_label}),
        )
    };
    assert_eq!(
        response(sources(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('galaris','Galaris','','{}'),('service','Services','','{}'),('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    let (created, work) = sources_fixture(pool, agent, &source_label).await?;
    let catalog = response(invoke("lab_list", json!({})), StatusCode::OK).await;
    assert_eq!(
        catalog["result"]["structuredContent"]["source_access"], true,
        "{catalog}"
    );
    let preview = || {
        invoke(
            "lab_topic_messages_preview",
            json!({"data":{"agent_id":agent,"connection_id":created[2],"user_id":"selected","date_from":"2020-01-01T00:00:00Z","date_to":"2020-01-02T00:00:00Z"}}),
        )
    };
    sqlx::query("INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,direction,room_id,user_id,text,status,created_at)
        SELECT gen_random_uuid(),c.id,c.service_id,'internal','hidden-'||i,'inbound','exchange',CASE WHEN i=1 THEN 'another' ELSE 'selected' END,'Example '||i,'admitted','2020-01-01'::timestamptz+i*interval '1 second'
        FROM connections c CROSS JOIN generate_series(1,502) i WHERE c.id=$1").bind(created[2]).execute(pool).await?;
    let body = response(preview(), StatusCode::OK).await;
    let range = &body["result"]["structuredContent"];
    assert_eq!(range["total_count"], 501, "{body}");
    assert_eq!(range["truncated"], false);
    assert_eq!(range["messages"].as_array().unwrap().len(), 501);
    assert_eq!(range["messages"][500]["message"]["text"], "Example 502");
    assert_eq!(range["messages"][0]["message"]["text"], "Example 2");
    assert!(!range.to_string().contains("hidden-"));
    let visible = response(sources(), StatusCode::OK).await;
    assert_eq!(
        visible["result"]["structuredContent"]["items"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        visible["result"]["structuredContent"]["items"][0]["source_id"],
        json!(work),
        "{visible}"
    );
    for key in [
        "dispatcher",
        "work_executor",
        "planner",
        "goal_tracking",
        "outcome_reflection",
        "voice_executor",
        "conversation_executor",
        "memory_extraction",
        "topic_classification",
    ] {
        let page = response(
            invoke(
                "lab_source_list",
                json!({"mechanism":key,"pagination":{},"search":format!("no match {work}")}),
            ),
            StatusCode::OK,
        )
        .await;
        assert_eq!(
            page["result"]["structuredContent"]["items"],
            json!([]),
            "{key} {page}"
        );
    }
    for (name, args) in [
        ("lab_topic_agent_list", json!({"pagination":{}})),
        (
            "lab_topic_person_list",
            json!({"pagination":{},"agent_id":agent}),
        ),
    ] {
        let page = response(invoke(name, args), StatusCode::OK).await;
        assert!(
            page["result"]["structuredContent"]["items"].is_array(),
            "{name} {page}"
        );
    }
    for name in ["lab_work_candidates", "lab_work_list"] {
        if name == "lab_work_list" {
            sqlx::query("INSERT INTO lab_work_items(work_id) VALUES($1)")
                .bind(work)
                .execute(pool)
                .await?;
        }
        let page = response(
            invoke(name, json!({"pagination":{},"search":source_label})),
            StatusCode::OK,
        )
        .await;
        assert_eq!(
            page["result"]["structuredContent"]["items"][0]["work_uri"],
            format!("galaris://work/{work}"),
            "{page}"
        );
    }
    sqlx::query("UPDATE public.connection_function_state SET state='ask' WHERE connection_id=$1 AND function_name='voice_turn_get'").bind(created[2]).execute(pool).await?;
    assert_eq!(
        response(sources(), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(
        response(preview(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM messenger_messages WHERE connection_id=$1")
        .bind(created[2])
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.work WHERE id=$1")
        .bind(work)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id=ANY($1)")
        .bind(created)
        .execute(pool)
        .await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(lab)
        .execute(pool)
        .await?;
    assert_eq!(
        response(invoke("lab_get", mechanism), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(lab)
        .execute(pool)
        .await?;

    sqlx::query("DELETE FROM lab_operations WHERE id=$1")
        .bind(op)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM lab_evaluation_datasets WHERE id=$1")
        .bind(dataset)
        .execute(pool)
        .await?;
    Ok(())
}

pub(super) async fn commands(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    role: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    let account:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='lab' RETURNING id").bind(agent).fetch_one(pool).await?;
    let inserted:Vec<i32>=sqlx::query_scalar("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('PROCESS_READ','PROCESS_LAUNCH','PROCESS_EVALUATION_EDIT','WORK_EXECUTOR_EVALUATION_EDIT','GOAL_TRACKING_EVALUATION_EDIT','TOPIC_CLASSIFICATION_EVALUATION_EDIT','DISPATCHER_EVALUATION_EDIT','EVALUATION_EDIT') ON CONFLICT DO NOTHING RETURNING privilege_id").bind(role).fetch_all(pool).await?;
    let forbidden=response(legacy(client,url,token,"tools/call",
        json!({"name":"lab_dataset_create","arguments":{"mechanism":"planner","invocation_key":"unauthorized","data":{"name":"Forbidden"}}})),StatusCode::OK).await;
    assert_eq!(forbidden["result"]["isError"], true, "{forbidden}");
    assert!(forbidden["result"]["_meta"]["galaris.authorization/v1"].is_null());
    let (created, source) = sources_fixture(pool, agent, "Synthetic source").await?;
    let mut synthetic = Uuid::nil();
    let process_account:i32 = sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code='process' RETURNING id")
        .bind(agent).fetch_one(pool).await?;
    let code = format!("lab_{}", Uuid::new_v4().simple());
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
        xmlns:g="https://galaris.ai/bpmn/v1"><process id="Benchmark" isExecutable="true">
        <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
          "variables":[{"name":"amount","type":"int","nullable":false,"default":{"type":"int","value":12}}]}
        </g:workflow></extensionElements>
        <startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables>
          <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></startEvent>
        <endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":["amount"]}</g:variables>
          <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></endEvent>
        <sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
        </process></definitions>"#;
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", upstream.local_addr().unwrap());
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    let mock = axum::Router::new().route("/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move {
                crate::app::lab::worker::tests::chunks(&body, json!({"cases":[{"input":{"amount":{"type":"int","value":27}}}]}))
            }
        }));
    let provider = tokio::spawn(async move { axum::serve(upstream, mock).await.unwrap() });
    let old_profile:Option<i32> = sqlx::query_scalar("SELECT profile_id FROM agents WHERE id=$1")
        .bind(agent).fetch_one(pool).await?;
    sqlx::query("WITH p AS (INSERT INTO llm_providers(name,base_url,is_active) VALUES($1,$2,true) RETURNING id),
        m AS (INSERT INTO llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token,pricing_updated_at)
        SELECT id,$1,'synthetic-process',$1,1000,2000,now() FROM p RETURNING id),
        profile AS (INSERT INTO llm_profiles(code,label,created_at,updated_at,text_high_llm_id)
        SELECT $1,'Process generation',now(),now(),id FROM m RETURNING id)
        UPDATE agents SET profile_id=profile.id FROM profile WHERE agents.id=$3")
        .bind(&code).bind(&endpoint).bind(agent).execute(pool).await?;
    let mut generated = Uuid::nil();
    let definition:i32 = sqlx::query_scalar("WITH share AS (INSERT INTO share_configs(id,resource_kind)
        VALUES(gen_random_uuid(),'process') RETURNING id)
        INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
        SELECT $1,s.id,$2,'Benchmark',$2,$3,share.id,'process' FROM services s CROSS JOIN share
        WHERE s.code='galaris' RETURNING id")
        .bind(agent).bind(&code).bind(xml).fetch_one(pool).await?;
    let archive = Uuid::new_v4();
    let series = Uuid::new_v4();
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'dataset')")
        .bind(archive)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO datasets(id,title,content,share_id,share_kind,owner_user_id) SELECT $1,'Campaign data','{}',$1,'dataset',user_id FROM agents WHERE id=$2").bind(archive).bind(agent).execute(pool).await?;
    sqlx::query("INSERT INTO lab_process_campaigns(id,owner_agent_id,dataset_id,process_code,title,invocation_key,fingerprint) VALUES($1,$2,$3,'sample','Synthetic','test','hash')").bind(series).bind(agent).bind(archive).execute(pool).await?;
    sqlx::query("INSERT INTO lab_process_cases(id,campaign_id,position,input,status) VALUES(gen_random_uuid(),$1,1,'{}','success'),(gen_random_uuid(),$1,2,'{}','queued')").bind(series).execute(pool).await?;
    let trace = Uuid::new_v4();
    let routing = Uuid::new_v4();
    let execution = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,'work_executor','Execution')")
        .bind(execution).execute(pool).await?;
    sqlx::query("UPDATE work SET execution_result=$2 WHERE id=$1").bind(source)
        .bind(json!({"prompt":"Check flight","result":"Arrived","messages":[{"type":"tool","tool_name":"work_get","tool_arguments":{"work_id":"sample"}}],"checkpoint":"excluded-field"})).execute(pool).await?;
    let mut confirmation = Value::Null;
    sqlx::query(
        "INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,'dispatcher','Routing')",
    )
    .bind(routing)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE work SET objective='Check calendar',effort='standard',dispatch_result=$2,data=$3 WHERE id=$1")
        .bind(source).bind(json!({"driver_code":"internal","decision":{"route":"EXEC","effort":"standard"},"prompt":"","system_prompt":""}))
        .bind(json!({"language":"fr","private":"excluded-field"})).execute(pool).await?;
    let tracking = Uuid::new_v4();
    let policy = "You decide whether a long-running Goal needs another work cycle";
    sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name,configuration) VALUES($1,'goal_tracking','Cycle',jsonb_build_object('system_prompt',$2::text))")
        .bind(tracking).bind(policy).execute(pool).await?;
    sqlx::query("INSERT INTO llm_calls(id,agent_id,started_at,created_at,updated_at,completed_at,status,
        provider_name,effective_model,requested_model,stream,request_messages,prompt,system_prompt,response_text,
        reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,duration)
        VALUES($1,$2,now(),now(),now(),now(),'completed','local','test','test',false,'[]',
        'Synthetic goal',$3,'','',$4,'{}',0,0,0,0,0,0,0)").bind(trace).bind(agent).bind(policy)
        .bind(json!([{"arguments":{"action":"STOP"}},{"arguments":"invalid"}])).execute(pool).await?;
    let mut captured = Value::Null;
    let topic = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,'topic_classification','Range')")
        .bind(topic).execute(pool).await?;
    let message = Uuid::new_v4();
    sqlx::query("INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,direction,room_id,user_id,text,status,created_at)
        SELECT $1,id,service_id,'internal','external-private','inbound','exchange','selected','Initial','admitted','2020-01-01T10:00:00Z' FROM connections WHERE id=$2")
        .bind(message).bind(created[2]).execute(pool).await?;
    let mut dataset = Value::Null;
    let mut case = Value::Null;
    let mut copy = Value::Null;
    let operation = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_operations(id,agent_id,input,status,created_at,updated_at) VALUES($1,$2,jsonb_build_object('action','lab_dataset_generate','mechanism','dispatcher'),'queued',now(),now())").bind(operation).bind(agent).execute(pool).await?;
    let queued = Uuid::new_v4();
    let run = Uuid::new_v4();
    let result = Uuid::new_v4();
    let campaign = Uuid::new_v4();
    for name in [
        "lab_process_dataset_create",
        "lab_process_dataset_generate",
        "lab_process_campaign_start",
        "lab_process_campaign_cancel",
        "dispatch_compare",
        "dispatch_confirm",
        "executor_compare",
        "executor_confirm",
        "trace_import",
        "lab_case_import",
        "lab_topic_messages_import",
        "lab_case_update",
        "lab_case_restore_source",
        "lab_dataset_create",
        "lab_dataset_update",
        "lab_case_create",
        "lab_case_update",
        "lab_case_duplicate",
        "lab_review_submit",
        "lab_content_read",
        "lab_run_cancel",
        "lab_run_delete",
        "lab_dataset_clone",
        "lab_case_delete",
        "lab_dataset_delete",
        "lab_work_add",
        "lab_work_diagnoses",
        "lab_operation_cancel",
        "lab_work_remove",
    ] {
        let is_trace = name == "trace_import";
        let executor = name.starts_with("executor_");
        let is_dispatch = name.starts_with("dispatch_") || executor;
        let confirm = name.ends_with("_confirm");
        let target = if executor { execution } else { routing };
        if is_dispatch && !confirm {
            confirmation = Value::Null;
        }
        let name = if is_trace || is_dispatch {
            "lab_case_import"
        } else {
            name
        };
        let mut args = match name {
            "lab_case_import" if is_dispatch => {
                json!({"dataset_id":target,"data":{"source_kind":"work","source_id":source,"confirmation_token":confirmation}})
            }
            "lab_case_import" if is_trace => {
                json!({"dataset_id":tracking,"data":{"source_kind":"llm_call","source_id":trace}})
            }
            "lab_process_dataset_create" => {
                json!({"title":"Synthetic cases","cases":[{"input":{"city":"Québec"},"expected":{"ok":true}}]})
            }
            "lab_process_dataset_generate" => json!({"code":code,"title":"Generated","count":1}),
            "lab_process_campaign_start" => json!({"code":code,"title":"Benchmark","dataset_document_id":generated,"mode":"simulation"}),
            "lab_process_campaign_cancel" => json!({"campaign_id":series}),
            "lab_case_import" => {
                json!({"dataset_id":topic,"data":{"source_kind":"messenger_message","source_id":message}})
            }
            "lab_topic_messages_import" => {
                json!({"dataset_id":topic,"data":{"agent_id":agent,"connection_id":created[2],"user_id":"selected","date_from":"2020-01-01T00:00:00Z","date_to":"2020-01-02T00:00:00Z"}})
            }
            "lab_content_read" => json!({"kind":"case","resource_id":case,"length":64}),
            "lab_dataset_create" => json!({"data":{"name":"Synthetic"}}),
            "lab_case_create" => json!({"dataset_id":dataset,"data":{"name":"Test"}}),
            "lab_dataset_update" => {
                json!({"dataset_id":dataset,"data":{"revision":1,"description":"Revised"}})
            }
            "lab_case_restore_source" => {
                let id: Uuid = serde_json::from_value(captured["id"].clone()).unwrap();
                sqlx::query("UPDATE lab_evaluation_cases SET source_capture=source_capture||'{\"output\":{\"topics\":[\"Recovered\"]}}'::jsonb WHERE id=$1")
                    .bind(id).execute(pool).await?;
                json!({"case_id":id,"revision":2})
            }
            "lab_case_update" if dataset.is_null() => {
                json!({"case_id":captured["id"],"data":{"revision":captured["revision"],"expected_output":{"topics":["  Travel  "]}}})
            }
            "lab_case_update" => {
                json!({"case_id":case,"data":{"revision":1,"name":"Edited","categories":["nominal","nominal"],"enabled":false}})
            }
            "lab_review_submit" => {
                sqlx::query("INSERT INTO lab_evaluation_runs(id,dataset_id,status) VALUES($1,$2,'completed')")
                    .bind(run).bind(Uuid::parse_str(dataset.as_str().unwrap()).unwrap()).execute(pool).await?;
                sqlx::query("INSERT INTO lab_evaluation_run_cases(id,run_id,case_snapshot,actual_output,score_details) VALUES($1,$2,'{}','{}','{}')")
                    .bind(result).bind(run).execute(pool).await?;
                sqlx::query(
                    "INSERT INTO lab_judgment_campaigns(id,run_id,configuration) VALUES($1,$2,$3)",
                )
                .bind(campaign)
                .bind(run)
                .bind(json!({"rubric":{"critical_failure_cap_percent":40,
                    "dimensions":[{"code":"quality","weight_percent":100}]}}))
                .execute(pool)
                .await?;
                json!({"data":{"campaign_id":campaign,"result_id":result,"dimensions":[{"code":"quality","score_percent":92,"assessment":"Clear"}],
                   "critical_failures":["missing evidence"],"explanation":"Synthetic assessment"}})
            }
            "lab_run_cancel" => {
                sqlx::query(
                    "INSERT INTO lab_evaluation_runs(id,dataset_id,status) VALUES($1,$2,'queued')",
                )
                .bind(queued)
                .bind(Uuid::parse_str(dataset.as_str().unwrap()).unwrap())
                .execute(pool)
                .await?;
                json!({"run_id":queued})
            }
            "lab_run_delete" => json!({"run_id":queued,"expected_status":"cancelled"}),
            "lab_dataset_clone" => json!({"dataset_id":dataset,"revision":2,"name":"Copy"}),
            "lab_dataset_delete" => json!({"dataset_id":dataset,"revision":2}),
            "lab_operation_cancel" => json!({"operation_id":operation}),
            "lab_work_add" | "lab_work_remove" => json!({"work_id":source}),
            "lab_work_diagnoses" => json!({"work_id":source,"pagination":{}}),
            _ => json!({"case_id":case,"revision":2}),
        };
        if !matches!(
            name,
            "lab_operation_cancel" | "lab_work_diagnoses" | "lab_content_read"
        ) {
            args["invocation_key"] = json!(Uuid::new_v4());
        }
        if !name.starts_with("lab_process_")
            && name != "lab_topic_messages_import"
            && name != "lab_operation_cancel"
            && !name.starts_with("lab_work_")
        {
            args["mechanism"] = json!(if executor {
                "work_executor"
            } else if is_dispatch {
                "dispatcher"
            } else if is_trace {
                "goal_tracking"
            } else if matches!(
                name,
                "lab_case_import" | "lab_case_update" | "lab_case_restore_source"
            ) && dataset.is_null()
            {
                "topic_classification"
            } else {
                "dispatcher"
            });
        }
        let call = |meta: Value| {
            legacy(
                client,
                url,
                token,
                "tools/call",
                json!({"name":name,"arguments":args,"_meta":meta}),
            )
        };
        if name == "lab_process_campaign_start" {
            let denied = response(call(json!({})), StatusCode::OK).await;
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
            sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
                VALUES($1,'process_start',true,'enabled')")
                .bind(process_account).execute(pool).await?;
        }
        let pending = response(call(json!({})), StatusCode::OK).await;
        if name == "lab_process_campaign_start" {
            assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM lab_process_campaigns WHERE dataset_document_id=$1)")
                .bind(generated).fetch_one(pool).await?);
        } else if name == "lab_process_dataset_generate" {
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
        let meta = &pending["result"]["_meta"];
        let ticket = meta["galaris.authorization/v1"]["request_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{name} {pending}"));
        assert_eq!(
            response(
                client
                    .post(format!("{approvals}/{ticket}/answer"))
                    .bearer_auth(session)
                    .json(
                        &json!({"approved":true,"remember":name == "lab_process_dataset_generate"})
                    ),
                StatusCode::OK
            )
            .await["accepted"],
            true
        );
        let done = response(call(meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{name} {done}");
        let value = &done["result"]["structuredContent"];
        match name {
            "lab_case_import" if is_dispatch && !confirm => {
                assert_eq!(value["code"], "dataset_parameters_mismatch", "{value}");
                confirmation = value["confirmation_token"].clone();
                assert_eq!(confirmation.as_str().unwrap().len(), 64);
                assert!(!value.to_string().contains("excluded-field"));
                assert_eq!(
                    sqlx::query_scalar::<_, i64>(
                        "SELECT count(*) FROM lab_evaluation_cases WHERE dataset_id=$1"
                    )
                    .bind(target)
                    .fetch_one(pool)
                    .await?,
                    0
                );
            }
            "lab_case_import" if executor => {
                assert_eq!(value["readiness"], "draft", "{value}");
                assert_eq!(value["input_data"]["variable_value"], "Check flight");
                assert_eq!(value["expected_output"]["action"], "read_status");
                assert!(!value.to_string().contains("excluded-field"));
            }
            "lab_case_import" if is_dispatch => {
                assert_eq!(value["readiness"], "draft", "{value}");
                assert_eq!(value["input_data"]["variable_value"], "Check calendar");
                assert_eq!(value["expected_output"]["route"], "EXEC");
            }
            "lab_process_dataset_create" => {
                synthetic = serde_json::from_value(value["dataset_id"].clone()).unwrap();
                assert_eq!(value["dataset_uri"], format!("data://{synthetic}"));
                let cases:Value=sqlx::query_scalar("SELECT content::jsonb FROM documents d WHERE id=$1 AND document_format='data' AND owner_agent_id=$2 AND revision=1 AND NOT EXISTS(SELECT FROM share_grants WHERE share_id=d.share_id)")
                    .bind(synthetic).bind(agent).fetch_one(pool).await?;
                assert_eq!(cases["synthetic"], true);
                assert_eq!(cases["cases"][0]["input"]["city"], "Québec");
                assert_eq!(cases["cases"][0]["responses"], json!({}));
            }
            "lab_process_dataset_generate" => {
                generated = serde_json::from_value(value["dataset_id"].clone()).unwrap();
                let cases:Value = sqlx::query_scalar("SELECT content::jsonb FROM documents WHERE id=$1 AND owner_agent_id=$2 AND owner_user_id IS NULL")
                    .bind(generated).bind(agent).fetch_one(pool).await?;
                assert_eq!(cases["cases"][0]["input"]["amount"]["value"], 27);
            }
            "lab_process_campaign_start" => {
                let id:Uuid = serde_json::from_value(value["id"].clone()).unwrap();
                assert_eq!(value["mode"], "simulation");
                assert_eq!(value["total"], 1);
                assert_eq!(value["items"][0]["status"], "queued");
                crate::app::lab::step_campaign(pool,id).await.unwrap();
                let result:(String,Option<Uuid>,Value) = sqlx::query_as(
                    "SELECT status,run_id,evidence FROM lab_process_cases WHERE campaign_id=$1")
                    .bind(id).fetch_one(pool).await?;
                assert_eq!(result.0,"success","{result:?}");
                assert_eq!(result.2["output"]["amount"]["value"], 27);
                assert!(result.1.is_none());
            }
            "lab_process_campaign_cancel" => {
                assert_eq!(value["status"], "cancelled");
                assert_eq!(value["items"][0]["status"], "success");
                assert_eq!(value["items"][1]["status"], "cancelled");
            }
            "lab_case_import" if is_trace => {
                assert_eq!(value["readiness"], "draft", "{value}");
                assert_eq!(value["expected_output"]["action"], "STOP");
                assert_eq!(
                    value["input_data"]["variable_value"],
                    json!({"status":"","result":""})
                );
            }
            "lab_case_import" | "lab_topic_messages_import" => {
                captured = value.clone();
                assert_eq!(value["readiness"], "draft");
                assert_eq!(value["input_data"]["variable_value"], json!(["Initial"]));
                assert_eq!(value["expected_output"]["topics"], json!([""]));
                assert!(!value.to_string().contains("external-private"));
            }
            "lab_dataset_create" => dataset = value["id"].clone(),
            "lab_case_create" => case = value["id"].clone(),
            "lab_dataset_update" => {
                assert_eq!(value["revision"], 2);
                assert_eq!(value["name"], "Synthetic");
            }
            "lab_case_restore_source" => {
                assert_eq!(value["readiness"], "ready");
                assert_eq!(value["revision"], 3);
                assert_eq!(value["expected_output"]["topics"], json!(["Recovered"]));
                assert_eq!(value["input_data"]["variable_value"], json!(["Initial"]));
            }
            "lab_case_update" if dataset.is_null() => {
                assert_eq!(value["readiness"], "ready");
                assert_eq!(value["expected_output"]["topics"], json!(["Travel"]));
            }
            "lab_case_update" => {
                assert_eq!(value["revision"], 2);
                assert_eq!(value["categories"], json!(["nominal"]));
            }
            "lab_case_duplicate" => {
                assert_eq!(value["derived_from_case_id"], case);
                assert_eq!(value["enabled"], false);
            }
            "lab_review_submit" => {
                assert_eq!(value["author_kind"], "agent");
                assert_eq!(value["verdict"], "fail");
                assert_eq!(value["score_percent"].as_f64(), Some(40.0));
                assert_eq!(value["agent_id"], agent);
                let mut repeat = args.clone();
                repeat["invocation_key"] = json!(Uuid::new_v4());
                let denied = response(
                    legacy(
                        client,
                        url,
                        token,
                        "tools/call",
                        json!({"name":name,"arguments":repeat}),
                    ),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(denied["result"]["isError"], true, "{denied}");
                assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
            }
            "lab_run_cancel" => {
                assert_eq!(value["status"], "cancelled");
                assert_eq!(value["cancel_requested"], true);
            }
            "lab_dataset_clone" => {
                copy = value["id"].clone();
                assert_eq!(value["case_count"], 2);
            }
            "lab_content_read" => {
                assert_eq!(value["content"].as_str().unwrap().chars().count(), 64);
                assert_eq!(value["offset_unit"], "character");
                assert_eq!(value["next_offset"], 64);
                assert_eq!(value["fingerprint"].as_str().unwrap().len(), 64);
            }
            "lab_operation_cancel" => assert_eq!(value["status"], "cancelled"),
            "lab_work_add" => assert_eq!(value["work"]["label"], "Synthetic source"),
            "lab_work_diagnoses" => assert_eq!(value["items"], json!([])),
            "lab_work_remove" => assert_eq!(value["removed"], true),
            _ => assert_eq!(value["deleted"], true),
        }
        assert_eq!(
            response(call(meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
        if is_dispatch {
            if confirm {
                sqlx::query("UPDATE work SET revision=revision+1 WHERE id=$1")
                    .bind(source)
                    .execute(pool)
                    .await?;
                assert_eq!(
                    response(call(meta.clone()), StatusCode::OK).await["result"],
                    done["result"]
                );
            }
            continue;
        }
        if is_trace {
            sqlx::query("UPDATE llm_calls SET status='failed' WHERE id=$1")
                .bind(trace)
                .execute(pool)
                .await?;
            assert_eq!(
                response(call(meta.clone()), StatusCode::OK).await["result"],
                done["result"]
            );
        } else if matches!(name, "lab_case_import" | "lab_topic_messages_import") {
            sqlx::query("UPDATE messenger_messages SET text='Revised' WHERE id=$1")
                .bind(message)
                .execute(pool)
                .await?;
            assert_eq!(
                response(call(meta.clone()), StatusCode::OK).await["result"],
                done["result"]
            );
            sqlx::query(
                "UPDATE public.connection_function_state SET state='ask'
                          WHERE connection_id=$1 AND function_name='voice_turn_get'",
            )
            .bind(created[2])
            .execute(pool)
            .await?;
            assert_eq!(
                response(call(meta.clone()), StatusCode::OK).await["result"]["isError"],
                true
            );
            sqlx::query(
                "UPDATE public.connection_function_state SET state='enabled'
                          WHERE connection_id=$1 AND function_name='voice_turn_get'",
            )
            .bind(created[2])
            .execute(pool)
            .await?;
            assert_eq!(
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM lab_evaluation_cases WHERE dataset_id=$1"
                )
                .bind(topic)
                .fetch_one(pool)
                .await?,
                if name == "lab_case_import" { 1 } else { 2 }
            );
            sqlx::query("UPDATE messenger_messages SET text='Initial' WHERE id=$1")
                .bind(message)
                .execute(pool)
                .await?;
        }
    }
    sqlx::query("DELETE FROM messenger_messages WHERE id=$1")
        .bind(message)
        .execute(pool)
        .await?;
    assert_eq!(sqlx::query("DELETE FROM lab_operations WHERE id=$1 AND status='cancelled' AND authorization_settled AND checkpoint->>'cancel_requested'='true'").bind(operation).execute(pool).await?.rows_affected(),1);
    let count = sqlx::query("DELETE FROM lab_commands WHERE agent_id=$1")
        .bind(agent)
        .execute(pool)
        .await?;
    assert_eq!(count.rows_affected(), 26);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    provider.abort();
    sqlx::query("UPDATE agents SET profile_id=$1 WHERE id=$2").bind(old_profile).bind(agent).execute(pool).await?;
    let inference: Uuid = sqlx::query_scalar(
        "SELECT a.inference_id FROM llm_inference_attempts a
         JOIN llm_calls c ON c.inference_attempt_id=a.id JOIN llms m ON m.id=c.llm_id
         WHERE m.code=$1",
    ).bind(&code).fetch_one(pool).await?;
    sqlx::query("DELETE FROM llm_execution_states WHERE inference_id=$1")
        .bind(inference)
        .execute(pool)
        .await?;
    for statement in [
        "DELETE FROM llm_calls WHERE inference_attempt_id IN (SELECT id FROM llm_inference_attempts WHERE inference_id=$1)",
        "DELETE FROM llm_inference_attempts WHERE inference_id=$1",
        "DELETE FROM llm_inferences WHERE id=$1",
    ] {
        assert_eq!(sqlx::query(statement).bind(inference).execute(pool).await?.rows_affected(), 1);
    }
    for statement in [
        "DELETE FROM llm_profiles WHERE code=$1",
        "DELETE FROM llms WHERE code=$1",
        "DELETE FROM llm_providers WHERE name=$1",
    ] {
        sqlx::query(statement).bind(&code).execute(pool).await?;
    }
    assert_eq!(sqlx::query("DELETE FROM lab_process_campaigns WHERE dataset_document_id=$1")
        .bind(generated).execute(pool).await?.rows_affected(),1);
    sqlx::query("WITH removed AS (DELETE FROM documents WHERE id=$1 RETURNING share_id)
        DELETE FROM share_configs WHERE id IN (SELECT share_id FROM removed)")
        .bind(generated).execute(pool).await?;
    sqlx::query("WITH removed AS (DELETE FROM process_definitions WHERE id=$1 RETURNING share_id)
        DELETE FROM share_configs WHERE id IN (SELECT share_id FROM removed)")
        .bind(definition).execute(pool).await?;
    sqlx::query("DELETE FROM connections WHERE id=$1").bind(process_account).execute(pool).await?;
    let share: Uuid = sqlx::query_scalar("DELETE FROM documents WHERE id=$1 RETURNING share_id")
        .bind(synthetic)
        .fetch_one(pool)
        .await?;
    sqlx::query("DELETE FROM share_configs WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM lab_process_campaigns WHERE id=$1")
        .bind(series)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM datasets WHERE id=$1")
        .bind(archive)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM share_configs WHERE id=$1")
        .bind(archive)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM lab_evaluation_datasets WHERE id=$1 OR id=$2")
        .bind(routing)
        .bind(execution)
        .execute(pool)
        .await?;
    assert_eq!(sqlx::query("DELETE FROM work WHERE id=$1 AND NOT EXISTS(SELECT FROM lab_work_items WHERE work_id=$1)").bind(source).execute(pool).await?.rows_affected(),1);
    sqlx::query("DELETE FROM connections WHERE id=ANY($1)")
        .bind(created)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM llm_calls WHERE id=$1")
        .bind(trace)
        .execute(pool)
        .await?;
    for id in [copy, dataset, json!(topic), json!(tracking)] {
        sqlx::query("DELETE FROM lab_evaluation_datasets WHERE id=$1::text::uuid")
            .bind(id.as_str().unwrap())
            .execute(pool)
            .await?;
    }
    sqlx::query("DELETE FROM service_action_authorizations WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=ANY($2)")
        .bind(role)
        .bind(inserted)
        .execute(pool)
        .await?;
    Ok(())
}

async fn sources_fixture(pool: &PgPool, agent: i32, label: &str) -> Result<(Vec<i32>, Uuid), sqlx::Error> {
    let mut created = Vec::new();
    for code in ["service", "galaris", "chat"] {
        let id:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code=$2 RETURNING id").bind(agent).bind(code).fetch_one(pool).await?;
        created.push(id);
    }
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','all')").bind(created[0]).execute(pool).await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'llm_call',true,'enabled'),($1,'llm_calls',true,'enabled'),($2,'chat_round_get',true,'enabled'),($2,'voice_turn_get',true,'enabled')").bind(created[1]).bind(created[2]).execute(pool).await?;
    let work = Uuid::new_v4();
    sqlx::query("INSERT INTO work(id,label,agent_id,status,ai,cost) VALUES($1,$3,$2,'EXEC',true,0)").bind(work).bind(agent).bind(label).execute(pool).await?;
    Ok((created, work))
}
