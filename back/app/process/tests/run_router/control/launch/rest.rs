use super::*;
use crate::app::process::rest_activities;
use std::sync::atomic::{AtomicUsize, Ordering};

async fn advance_run(pool: &sqlx::PgPool, run: Uuid) -> Result<(), sqlx::Error> {
    while Box::pin(crate::app::process::scheduled_worker::step_selected(pool, None, Some(run))).await? {}
    Ok(())
}

const XML: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:g="https://galaris.ai/bpmn/v1">
<process id="Process" isExecutable="true">
<extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"galaris",
"variables":[{"name":"method","type":"string","nullable":false},{"name":"amount","type":"int","nullable":false}]}</g:workflow></extensionElements>
<startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount"]}</g:variables><g:config>{}</g:config></extensionElements></startEvent>
<serviceTask id="Rest"><extensionElements><g:variables>{"inputs":["amount"],"outputs":["method"]}</g:variables>
<g:config>{"activity_kind":"rest","service_code":"fixture","request":{"method":"POST","path":"synthetic",
"json_body":{"values":[{"$expr":"input.amount"}]}},
"external_output":{"method":{"$expr":"result.body.method"}}}</g:config></extensionElements></serviceTask>
<endEvent id="End"><extensionElements><g:variables>{"outputs":["method"]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
<sequenceFlow id="First" sourceRef="Start" targetRef="Rest"/>
<sequenceFlow id="Next" sourceRef="Rest" targetRef="End"/>
</process></definitions>"#;

fn two_steps(xml: &str, code: &str) -> String {
    // XML order is deliberately different from execution order.
    xml.replace("<serviceTask id=\"Rest\">",&format!(r#"
        <serviceTask id="Deliver"><extensionElements><g:variables>{{"inputs":["method"],"outputs":["method"]}}</g:variables>
        <g:config>{{"activity_kind":"rest","service_code":"{code}","request":{{"method":"POST","path":"deliver",
        "json_body":{{"previous":{{"$expr":"input.method"}}}}}},"external_output":{{"method":{{"$expr":"result.body.method"}}}}}}</g:config>
        </extensionElements></serviceTask><serviceTask id="Rest">"#))
        .replace(r#"sourceRef="Rest" targetRef="End"/>"#,r#"sourceRef="Rest" targetRef="Deliver"/>
            <sequenceFlow id="Last" sourceRef="Deliver" targetRef="End"/>"#)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_http_launch_rest_sends_once_and_replays_terminal_receipt()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(
        &pool,
        format!("rest-owner-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let denied = user(&pool, format!("rest-read-{marker}"), Some("PROCESS_READ")).await;
    let (agent, definition, _) = seed_definition(&pool, owner.id, &marker).await;
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    let deliveries = Arc::new(AtomicUsize::new(0));
    let delivered = deliveries.clone();
    let large_hits = Arc::new(AtomicUsize::new(0));
    let large_observed = large_hits.clone();
    let service = axum::Router::new()
        .route(
            "/large",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| async move {
                let count = body["values"][0].as_str().unwrap().len();
                assert_eq!(count, 2_000_001);
                large_observed.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({"items":[{},{"count":count}]}))
            }),
        )
        .route(
            "/synthetic",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(body, json!({"values":[12]}));
                observed.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({"method":"POST"}))
            }),
        )
        .route(
            "/deliver",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(body, json!({"previous":"POST"}));
                delivered.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({"method":"DELIVERED"}))
            }),
        );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, service).await.unwrap() });
    let code = format!("rest_{marker}");
    let xml = XML.replace("fixture", &code);
    let browser = ControlServer::start(&pool).await;
    let endpoint = format!(
        "{}/internal/definitions/realtime-process-{marker}/runs",
        browser.root
    );
    let launch = json!({"agent_id":agent,"idempotency_key":"rest-example","start_event_id":"Start",
            "input":{"amount":{"type":"int","value":12}}});
    let send = |user: &User| {
        browser
            .http
            .post(&endpoint)
            .bearer_auth(user.token(&browser.key))
            .json(&launch)
            .send()
    };
    let install = async |source: &str| {
        sqlx::query("UPDATE process_definitions SET bpmn_xml=$2 WHERE id=$1")
            .bind(definition)
            .bind(source)
            .execute(&pool)
            .await
            .unwrap();
    };
    install(&xml).await;
    assert_eq!(send(&denied).await?.status(), StatusCode::FORBIDDEN);
    for bad in [
        xml.replace("isExecutable=\"true\"", "isExecutable=\"false\""),
        xml.replace("result.body.method", "unsupported()"),
        xml.replace(
            "\"activity_kind\"",
            "\"preprocess\":\"pass\",\"activity_kind\"",
        ),
    ] {
        install(&bad).await;
        let reply = send(&owner).await?;
        assert_eq!(
            reply.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{}",
            reply.text().await?
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM process_runs WHERE process_id=$1")
            .bind(definition)
            .fetch_one(&pool)
            .await?,
        0
    );
    let rejected = async |source: &str, missing_connection: bool| -> Result<(), Box<dyn std::error::Error>> {
        install(source).await;
        let mut args = launch.clone();
        args["idempotency_key"] = json!(Uuid::new_v4());
        let reply = browser.http.post(&endpoint).bearer_auth(owner.token(&browser.key))
            .json(&args).send().await?;
        if !missing_connection && reply.status() == StatusCode::UNPROCESSABLE_ENTITY {
            return Ok(());
        }
        let receipt = reply.error_for_status()?.json::<Value>().await?;
        let run: Uuid = serde_json::from_value(receipt["run_id"].clone())?;
        advance_run(&pool, run).await?;
        let attempt: Option<Uuid> = sqlx::query_scalar(
            "SELECT a.id FROM process_node_attempts a JOIN process_node_runs n ON n.id=a.node_run_id
             WHERE n.run_id=$1 AND a.status='rest_ready'")
            .bind(run).fetch_optional(&pool).await?;
        if missing_connection { assert!(attempt.is_some()); }
        if let Some(id) = attempt {
            rest_activities::step(&pool, id, None).await?;
            advance_run(&pool, run).await?;
        }
        let state: String = sqlx::query_scalar("SELECT status FROM process_runs WHERE id=$1")
            .bind(run).fetch_one(&pool).await?;
        assert_eq!(state, "error");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        Ok(())
    };
    rejected(&xml, true).await?;
    sqlx::query("WITH s AS (
        INSERT INTO services(code,label,description,connection_schema,rest_config)
        VALUES($1,$1,'','{}',$2) RETURNING id)
        INSERT INTO connections(service_id,agent_id,active,singleton_key) SELECT id,$3,true,NULL FROM s")
        .bind(&code).bind(json!({"base_url":base})).bind(agent).execute(&pool).await?;
    for bad in [
        xml.replace("input.amount", "input.missing"),
        xml.replace("input.amount", "input.amount()"),
        xml.replace(r#""inputs":["amount"],"outputs""#, r#""outputs""#),
        xml.replace("\"POST\"", "\"UNSUPPORTED\""),
    ] {
        rejected(&bad, false).await?;
    }
    install(&xml).await;
    let (a, b) = tokio::join!(send(&owner), send(&owner));
    let a = a?.error_for_status()?.json::<Value>().await?;
    let b = b?.error_for_status()?.json::<Value>().await?;
    assert_eq!(a["run_id"], b["run_id"]);
    assert_ne!(a["deduplicated"], b["deduplicated"]);
    let run = Uuid::parse_str(a["run_id"].as_str().unwrap())?;
    advance_run(&pool, run).await?;
    let (attempt,receipt):(Uuid,Value)=sqlx::query_as(
        "SELECT a.id,a.receipt FROM process_node_attempts a JOIN process_node_runs n ON n.id=a.node_run_id
        WHERE n.run_id=$1 AND n.node_key='Rest' AND n.status='waiting' AND a.status='rest_ready'")
        .bind(run).fetch_one(&pool).await?;
    assert_eq!(
        receipt,
        json!({"request":{"method":"POST","path":"synthetic","json_body":{"values":[12]}}})
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    install(&xml.replace("synthetic", "changed")).await;
    let (a, b) = tokio::join!(
        rest_activities::step(&pool, attempt, None),
        rest_activities::step(&pool, attempt, None)
    );
    a?;
    b?;
    for _ in 0..2 {
        rest_activities::step(&pool, attempt, None).await?;
    }
    advance_run(&pool, run).await?;
    let output: Value =
        sqlx::query_scalar("SELECT output FROM process_runs WHERE id=$1 AND status='success'")
            .bind(run)
            .fetch_one(&pool)
            .await?;
    assert_eq!(output["method"], json!({"type":"string","value":"POST"}));
    let replay = send(&owner)
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(replay["run_id"], run.to_string());
    assert_eq!(replay["status"], "success");
    assert_eq!(replay["deduplicated"], true);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    // A restart uses the new definition, while the initial run keeps its old path.
    let command = Uuid::new_v4();
    let restart = || {
        browser
            .http
            .post(format!("{}/internal/runs/{run}/retry", browser.root))
            .bearer_auth(owner.token(&browser.key))
            .json(&json!({"mode":"restart","command_key":command}))
            .send()
    };
    let (a, b) = tokio::join!(restart(), restart());
    let a = a?.error_for_status()?.json::<Value>().await?;
    let b = b?.error_for_status()?.json::<Value>().await?;
    let next: Uuid = serde_json::from_value(a["run_id"].clone())?;
    assert_ne!(next, run);
    assert_eq!(b["run_id"], a["run_id"]);
    assert_ne!(a["deduplicated"], b["deduplicated"]);
    advance_run(&pool, next).await?;
    let receipt: Value = sqlx::query_scalar(
        "SELECT a.receipt FROM process_node_attempts a
        JOIN process_node_runs n ON n.id=a.node_run_id WHERE n.run_id=$1 AND a.status='rest_ready'",
    )
    .bind(next)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        receipt["request"],
        json!({"method":"POST","path":"changed","json_body":{"values":[12]}})
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    // Removing the REST configuration after admission produces an explicit
    // rejection. An HTTP error or a lost response would not qualify.
    let failed: Uuid = sqlx::query_scalar(
        "SELECT a.id FROM process_node_attempts a JOIN process_node_runs n
        ON n.id=a.node_run_id WHERE n.run_id=$1",
    )
    .bind(next)
    .fetch_one(&pool)
    .await?;
    sqlx::query("UPDATE services SET rest_config=NULL WHERE code=$1")
        .bind(&code)
        .execute(&pool)
        .await?;
    rest_activities::step(&pool, failed, None).await?;
    advance_run(&pool, next).await?;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    sqlx::query("UPDATE services SET rest_config=$2 WHERE code=$1")
        .bind(&code)
        .bind(json!({"base_url":base}))
        .execute(&pool)
        .await?;
    let revision:i32=sqlx::query_scalar("UPDATE process_definitions SET bpmn_xml=$2,revision=revision+1 WHERE id=$1 RETURNING revision")
        .bind(definition).bind(&xml).fetch_one(&pool).await?;
    let resume = |rev: i32| {
        browser
            .http
            .post(format!("{}/internal/runs/{next}/retry", browser.root))
            .bearer_auth(owner.token(&browser.key))
            .json(&json!({"mode":"continue","command_key":command,"revision":rev}))
            .send()
    };
    assert_eq!(
        resume(revision - 1).await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (a, b) = tokio::join!(resume(revision), resume(revision));
    let a = a?.json::<Value>().await?;
    let b = b?.json::<Value>().await?;
    assert_eq!(a["status"], "queued", "{a}");
    assert_eq!(a["run_id"], b["run_id"], "{b}");
    assert_ne!(a["deduplicated"], b["deduplicated"]);
    let resumed: Uuid = serde_json::from_value(a["run_id"].clone())?;
    advance_run(&pool, resumed).await?;
    let attempt: Uuid = sqlx::query_scalar(
        "SELECT a.id FROM process_node_attempts a JOIN process_node_runs n ON n.id=a.node_run_id
        WHERE n.run_id=$1 AND n.admission_order=1 AND n.node_key='Rest' AND a.status='rest_ready'",
    )
    .bind(resumed)
    .fetch_one(&pool)
    .await?;
    for _ in 0..3 {
        rest_activities::step(&pool, attempt, None).await?;
    }
    advance_run(&pool, resumed).await?;
    let nodes:Vec<String>=sqlx::query_scalar("SELECT node_key FROM process_node_runs WHERE run_id=$1 AND status='success' ORDER BY admission_order")
        .bind(resumed).fetch_all(&pool).await?;
    assert_eq!(nodes, ["Rest", "End"]);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    install(&xml.replace("synthetic", "changed")).await;
    let replay = resume(revision)
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(replay["run_id"], a["run_id"]);
    assert_eq!(replay["status"], "success");
    assert_eq!(replay["deduplicated"], true);
    let chain = two_steps(&xml, &code);
    install(&chain).await;
    let mut args = launch.clone();
    args["idempotency_key"] = json!("two-rest-steps");
    let result = browser
        .http
        .post(&endpoint)
        .bearer_auth(owner.token(&browser.key))
        .json(&args)
        .send()
        .await?
        .json::<Value>()
        .await?;
    assert_eq!(result["status"], "queued", "{result}");
    let chain_id: Uuid = serde_json::from_value(result["run_id"].clone())?;
    let pending = |run: Uuid| {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT a.id FROM process_node_attempts a
        JOIN process_node_runs n ON n.id=a.node_run_id WHERE n.run_id=$1 AND a.status='rest_ready'",
        )
        .bind(run)
        .fetch_one(&pool)
    };
    advance_run(&pool, chain_id).await?;
    let first = pending(chain_id).await?;
    rest_activities::step(&pool, first, None).await?;
    let (a, b) = tokio::join!(
        rest_activities::step(&pool, first, None),
        rest_activities::step(&pool, first, None)
    );
    a?;
    b?;
    advance_run(&pool, chain_id).await?;
    let second = pending(chain_id).await?;
    assert_ne!(first, second);
    sqlx::query("UPDATE services SET rest_config=NULL WHERE code=$1")
        .bind(&code)
        .execute(&pool)
        .await?;
    rest_activities::step(&pool, second, None).await?;
    advance_run(&pool, chain_id).await?;
    assert_eq!(deliveries.load(Ordering::SeqCst), 0);
    sqlx::query("UPDATE services SET rest_config=$2 WHERE code=$1")
        .bind(&code)
        .bind(json!({"base_url":base}))
        .execute(&pool)
        .await?;
    let continued = browser
        .http
        .post(format!("{}/internal/runs/{chain_id}/retry", browser.root))
        .bearer_auth(owner.token(&browser.key))
        .json(&json!({"mode":"continue","command_key":Uuid::new_v4(),"revision":revision}))
        .send()
        .await?
        .json::<Value>()
        .await?;
    assert_eq!(continued["status"], "queued", "{continued}");
    let final_run: Uuid = serde_json::from_value(continued["run_id"].clone())?;
    advance_run(&pool, final_run).await?;
    let last = pending(final_run).await?;
    // The provider receipt commits while the background worker is offline.
    // A replacement worker must apply it without another HTTP request.
    rest_activities::step(&pool, last, None).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM process_node_attempts WHERE id=$1")
            .bind(last).fetch_one(&pool).await?,
        "returned",
    );
    advance_run(&pool, final_run).await?;
    rest_activities::step(&pool, last, None).await?;
    let output: Value =
        sqlx::query_scalar("SELECT output FROM process_runs WHERE id=$1 AND status='success'")
            .bind(final_run)
            .fetch_one(&pool)
            .await?;
    assert_eq!(output["method"]["value"], "DELIVERED");
    assert_eq!(deliveries.load(Ordering::SeqCst), 1);
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    let source = xml
        .replace("\"type\":\"int\"", "\"type\":\"string\"")
        .replace(
            "\"type\":\"string\",\"nullable\":false},{\"name\":\"amount\"",
            "\"type\":\"object\",\"nullable\":false},{\"name\":\"amount\"",
        )
        .replace("\"path\":\"synthetic\"", "\"path\":\"large\"")
        .replace("input.amount", "input['selected']")
        .replace(
            "\"activity_kind\":\"rest\"",
            r#""input_mapping":{"selected":{"$expr":"data.amount"}},"activity_kind":"rest""#,
        )
        .replace("result.body.method", "result.body.items[-1]");
    install(&source).await;
    let request = json!({"agent_id":agent,"idempotency_key":"rest-large","start_event_id":"Start",
        "input":{"amount":{"type":"string","value":"x".repeat(2_000_001)}}});
    let large = browser
        .http
        .post(&endpoint)
        .bearer_auth(owner.token(&browser.key))
        .json(&request)
        .send()
        .await?;
    assert!(large.status().is_success(), "{}", large.text().await?);
    let response: Value = large.json().await?;
    let run: Uuid = serde_json::from_value(response["run_id"].clone())?;
    advance_run(&pool, run).await?;
    let last = pending(run).await?;
    for _ in 0..3 {
        rest_activities::step(&pool, last, None).await?;
    }
    advance_run(&pool, run).await?;
    let output: Value =
        sqlx::query_scalar("SELECT output FROM process_runs WHERE id=$1 AND status='success'")
            .bind(run)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        output["method"]["value"]["count"],
        json!({"type":"int","value":2_000_001})
    );
    assert_eq!(large_hits.load(Ordering::SeqCst), 1);

    let (other, _, _) =
        seed_definition(&pool, owner.id, &Uuid::new_v4().simple().to_string()).await;
    sqlx::query(
        "INSERT INTO connections(service_id,agent_id,active,singleton_key)
        SELECT id,$1,true,NULL FROM services WHERE code=$2",
    )
    .bind(other)
    .bind(&code)
    .execute(&pool)
    .await?;
    let alternate=xml
        .replace(r#""variables":[{"name":"method""#,
            &format!(r#""actors":[{{"id":"delivery","kind":"agent","name":"Delivery","agent_id":{other}}}],"variables":[{{"name":"method""#))
        .replace(r#""activity_kind":"rest""#,r#""activity_kind":"rest","actor":"delivery""#)
        .replace(r#"<sequenceFlow id="First" sourceRef="Start" targetRef="Rest"/>"#,r#"
            <intermediateCatchEvent id="delay"><timerEventDefinition>
                <timeDate>2024-01-01T00:00:00Z</timeDate></timerEventDefinition></intermediateCatchEvent>
            <sequenceFlow id="First" sourceRef="Start" targetRef="delay"/>
            <sequenceFlow id="Call" sourceRef="delay" targetRef="Rest"/>"#);
    install(&alternate).await;
    for revoke in [false, true] {
        let mut args = launch.clone();
        args["idempotency_key"] = json!(format!("scheduled-rest-{revoke}"));
        let response = browser
            .http
            .post(&endpoint)
            .bearer_auth(owner.token(&browser.key))
            .json(&args)
            .send()
            .await?;
        assert!(response.status().is_success(), "{}", response.text().await?);
        let receipt: Value = response.json().await?;
        let run: Uuid = serde_json::from_value(receipt["run_id"].clone())?;
        let step = || crate::app::process::scheduled_worker::step_selected(&pool, None, Some(run));
        for _ in 0..6 {
            if !step().await? {
                break;
            }
        }
        let attempt = pending(run).await?;
        if revoke {
            sqlx::query(
                "UPDATE connections SET active=false WHERE agent_id=$1
                AND service_id=(SELECT id FROM services WHERE code=$2)",
            )
            .bind(other)
            .bind(&code)
            .execute(&pool)
            .await?;
        }
        rest_activities::step(&pool, attempt, None).await?;
        rest_activities::step(&pool, attempt, None).await?;
        assert!(step().await?);
        if !revoke {
            assert!(step().await?);
        }
        let status: String = sqlx::query_scalar("SELECT status FROM process_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await?;
        assert_eq!(status, if revoke { "error" } else { "success" });
        assert_eq!(hits.load(Ordering::SeqCst), 4);
    }
    for (name, marker) in [
        (
            "counter",
            r#"<standardLoopCharacteristics><loopCondition>$loopCounter &lt; 2</loopCondition></standardLoopCharacteristics>"#,
        ),
        (
            "instances",
            r#"<multiInstanceLoopCharacteristics isSequential="true"><loopCardinality>2</loopCardinality></multiInstanceLoopCharacteristics>"#,
        ),
    ] {
        install(&xml.replace("</serviceTask>", &format!("{marker}</serviceTask>"))).await;
        let mut args = launch.clone();
        args["idempotency_key"] = json!(format!("repeat-{name}"));
        let response = browser
            .http
            .post(&endpoint)
            .bearer_auth(owner.token(&browser.key))
            .json(&args)
            .send()
            .await?;
        assert!(response.status().is_success(), "{}", response.text().await?);
        let receipt: Value = response.json().await?;
        let run: Uuid = serde_json::from_value(receipt["run_id"].clone())?;
        let step = || crate::app::process::scheduled_worker::step_selected(&pool, None, Some(run));
        for _ in 0..2 {
            assert!(step().await?);
        }
        let before = hits.load(Ordering::SeqCst);
        for _ in 0..2 {
            assert!(step().await?);
            let attempt = pending(run).await?;
            rest_activities::step(&pool, attempt, None).await?;
            rest_activities::step(&pool, attempt, None).await?;
            assert!(step().await?);
        }
        assert!(step().await?);
        assert!(!step().await?);
        assert_eq!(hits.load(Ordering::SeqCst) - before, 2);
        let status: String = sqlx::query_scalar("SELECT status FROM process_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await?;
        assert_eq!(status, "success");
    }


    server.abort();
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_mcp_launch_rest_binds_account_and_rechecks_grant()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::{process::mcp::change, process::mcp::Change as ProcessChange};
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(
        &pool,
        format!("rest-agent-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let (agent, definition, _) = seed_definition(&pool, owner.id, &marker).await;
    let key = Encryption::from_master_key(Some("synthetic process REST integration key"), false)?;
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    let delivered = hits.clone();
    let service = axum::Router::new()
        .route(
            "/synthetic",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| async move {
                observed.fetch_add(1, Ordering::SeqCst);
                assert_eq!(body, json!({"values":[13]}));
                axum::Json(json!({"method":"POST"}))
            }),
        )
        .route(
            "/deliver",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(body, json!({"previous":"POST"}));
                delivered.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({"method":"DELIVERED"}))
            }),
        );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, service).await.unwrap() });
    let code = format!("rest_{marker}");
    sqlx::query("UPDATE process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition)
        .bind(XML.replace("fixture", &code))
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='process'")
        .bind(agent).execute(&pool).await?;
    let connection:i32=sqlx::query_scalar("WITH s AS (
        INSERT INTO services(code,label,description,connection_schema,rest_config)
        VALUES($1,$1,'','{}',$2) RETURNING id)
        INSERT INTO connections(service_id,agent_id,active,singleton_key) SELECT id,$3,true,NULL FROM s RETURNING id")
        .bind(&code).bind(json!({"base_url":base})).bind(agent).fetch_one(&pool).await?;
    let downstream = format!("deliver_{marker}");
    let delivery_id:i32=sqlx::query_scalar("WITH s AS (
        INSERT INTO services(code,label,description,connection_schema,rest_config)
        VALUES($1,$1,'','{}',$2) RETURNING id)
        INSERT INTO connections(service_id,agent_id,active,singleton_key) SELECT id,$3,true,NULL FROM s RETURNING id")
        .bind(&downstream).bind(json!({"base_url":base})).bind(agent).fetch_one(&pool).await?;
    let mut previous = Uuid::nil();
    for scenario in [
        "normal",
        "replaced",
        "restart",
        "chain",
        "replace_downstream",
        "revoked",
    ] {
        if scenario == "chain" {
            sqlx::query("UPDATE process_definitions SET bpmn_xml=$2 WHERE id=$1")
                .bind(definition)
                .bind(two_steps(&XML.replace("fixture", &code), &downstream))
                .execute(&pool)
                .await?;
        }
        let operation = Uuid::new_v4();
        let (op, args) = if scenario == "restart" {
            (
                ProcessChange::Retry,
                json!({"run_id":previous,"idempotency_key":operation}),
            )
        } else {
            (
                ProcessChange::Start,
                json!({"workflow_id":format!("realtime-process-{marker}"),"idempotency_key":operation,"input":{"amount":13}}),
            )
        };
        let mut tx = pool.begin().await?;
        if scenario == "restart" {
            let mut probe = sqlx::Acquire::begin(&mut tx).await?;
            sqlx::query("UPDATE process_runs SET error_code='effect_outcome_unknown' WHERE id=$1")
                .bind(previous)
                .execute(&mut *probe)
                .await?;
            assert!(
                Box::pin(change::snapshot(
                    &mut probe,
                    agent,
                    "usage",
                    op,
                    &args,
                    operation,
                    Some(&key)
                ))
                .await
                .is_err()
            );
            probe.rollback().await?;
        }
        let before = Box::pin(change::snapshot(
            &mut tx,
            agent,
            "usage",
            op,
            &args,
            operation,
            Some(&key),
        ))
        .await?;
        let first = Box::pin(change::apply(
            &mut tx,
            owner.id,
            op,
            &args,
            &before,
            None,
            operation,
            Some(&key),
        ))
        .await?;
        let second = Box::pin(change::apply(
            &mut tx,
            owner.id,
            op,
            &args,
            &before,
            None,
            operation,
            Some(&key),
        ))
        .await?;
        assert_eq!(second["run_id"], first["run_id"]);
        assert_eq!(second["deduplicated"], true);
        let run: Uuid = serde_json::from_value(first["run_id"].clone())?;
        assert_ne!(run, previous);
        previous = run;
        tx.commit().await?;
        advance_run(&pool, run).await?;
        let attempt:Uuid=sqlx::query_scalar("SELECT a.id FROM process_node_attempts a JOIN process_node_runs n ON n.id=a.node_run_id WHERE n.run_id=$1 AND a.status='rest_ready'").bind(run).fetch_one(&pool).await?;
        if scenario == "replaced" {
            sqlx::query("WITH old AS (UPDATE connections SET active=false WHERE id=$1 RETURNING service_id,agent_id)
                INSERT INTO connections(service_id,agent_id,active,singleton_key) SELECT service_id,agent_id,true,NULL FROM old")
                .bind(connection).execute(&pool).await?;
        } else if scenario == "revoked" {
            sqlx::query("DELETE FROM role_privileges WHERE role_id=$1")
                .bind(owner.role)
                .execute(&pool)
                .await?;
        }
        for _ in 0..3 {
            rest_activities::step(&pool, attempt, Some(&key)).await?;
        }
        advance_run(&pool, run).await?;
        let attempt = if matches!(scenario, "chain" | "replace_downstream") {
            let next:Uuid=sqlx::query_scalar("SELECT a.id FROM process_node_attempts a JOIN process_node_runs n ON n.id=a.node_run_id WHERE n.run_id=$1 AND n.node_key='Deliver' AND a.status='rest_ready'").bind(run).fetch_one(&pool).await?;
            if scenario == "replace_downstream" {
                sqlx::query("WITH old AS (UPDATE connections SET active=false WHERE id=$1 RETURNING service_id,agent_id)
                    INSERT INTO connections(service_id,agent_id,active,singleton_key) SELECT service_id,agent_id,true,NULL FROM old")
                    .bind(delivery_id).execute(&pool).await?;
            }
            for _ in 0..3 {
                rest_activities::step(&pool, next, Some(&key)).await?;
            }
            advance_run(&pool, run).await?;
            next
        } else {
            attempt
        };
        let (status, attempt_status): (String, String) = sqlx::query_as(
            "SELECT r.status,a.status FROM process_runs r JOIN process_node_runs n ON n.run_id=r.id
             JOIN process_node_attempts a ON a.node_run_id=n.id WHERE r.id=$1 AND a.id=$2",
        )
        .bind(run)
        .bind(attempt)
        .fetch_one(&pool)
        .await?;
        if matches!(scenario, "normal" | "restart" | "chain") {
            assert_eq!(status, "success");
        } else {
            assert_eq!(status, "error", "{scenario}");
            assert_eq!(attempt_status, "failed", "{scenario}");
        }
        let expected = match scenario {
            "normal" | "replaced" => 1,
            "restart" => 2,
            "chain" => 4,
            _ => 5,
        };
        assert_eq!(hits.load(Ordering::SeqCst), expected, "{scenario}");
    }
    server.abort();
    Ok(())
}
