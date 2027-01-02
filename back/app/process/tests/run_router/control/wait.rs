use super::*;

const XML: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="urn:synthetic:orders">
    <message id="Delivery" name="order.delivered"/>
    <process id="Process" isExecutable="true">
    <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
      "variables":[{"name":"order","type":"string","nullable":false,"default":{"type":"string","value":"order-1"}}]}
    </g:workflow></extensionElements>
    <startEvent id="Start"><extensionElements><g:variables>{"inputs":["order"]}</g:variables>
      <g:config>{}</g:config></extensionElements></startEvent>
    <intermediateCatchEvent id="Wait">
      <extensionElements><g:variables>{"inputs":["order"]}</g:variables>
      <g:config>{"event_name":"old.name","correlation_variable":"order"}</g:config></extensionElements>
      <messageEventDefinition messageRef="Delivery"/>
    </intermediateCatchEvent>
    <endEvent id="End"><extensionElements><g:variables>{"outputs":["order"]}</g:variables>
      <g:config>{}</g:config></extensionElements></endEvent>
    <sequenceFlow id="First" sourceRef="Start" targetRef="Wait"/>
    <sequenceFlow id="Next" sourceRef="Wait" targetRef="End"/>
    </process></definitions>"#;

#[test]
fn named_wait_requires_a_declared_message_and_string_correlation() {
    use crate::app::process::execution_plan::Plan;
    let (plan, _) = Plan::compile(XML).unwrap();
    assert!(!plan.is_local());
    assert_eq!(plan.named_wait("Wait").unwrap().0, "order.delivered");
    assert!(plan.transition("Wait", &json!({})).is_none());
    for unsupported in [
        XML.replace("messageRef=\"Delivery\"", "messageRef=\"Unknown\""),
        XML.replace("order.delivered", "order delivered"),
        XML.replace("\"event_name\":\"old.name\",", ""),
        XML.replace(
            "\"correlation_variable\":\"order\"",
            "\"correlation_variable\":\"other\"",
        ),
        XML.replace("\"string\"", "\"int\"")
            .replace("\"order-1\"", "1"),
    ] {
        assert!(Plan::compile(&unsupported).is_none());
    }
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_named_wait_consumes_one_delivery_and_stops_on_cancel() {
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(
        &pool,
        format!("process-wait-owner-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let (agent, definition, _) = seed_definition(&pool, owner.id, &marker).await;
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition)
        .bind(XML)
        .execute(&pool)
        .await
        .unwrap();
    let browser = ControlServer::start(&pool).await;
    let token = owner.token(&browser.key);
    enum Scenario {
        Delivered,
        Cancelled,
        Unrecorded,
    }
    for scenario in [
        Scenario::Delivered,
        Scenario::Cancelled,
        Scenario::Unrecorded,
    ] {
        let mut tx = pool.begin().await.unwrap();
        let run = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
            .await
            .unwrap().0;
        tx.commit().await.unwrap();
        let step = || scheduled_worker::step_selected(&pool, None, Some(run));
        for _ in 0..3 {
            assert!(step().await.unwrap());
        }
        let occurrence: Uuid = sqlx::query_scalar(
            "SELECT n.id FROM public.process_node_runs n
            JOIN public.process_runs r ON r.id=n.run_id WHERE n.run_id=$1 AND n.node_key='Wait'
            AND n.status='waiting' AND n.started_at IS NOT NULL AND r.status='running'
            AND r.engine_metadata#>>'{native,wait_refresh_at}'='infinity'",
        )
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!step().await.unwrap());
        let url = format!("{}/internal/runs/{run}", browser.root);
        let id = Uuid::new_v4();
        let post = |correlation: &str| {
            browser
                .http
                .post(format!("{url}/events"))
                .bearer_auth(&token)
                .json(&json!({"event_id":id,"name":"order.delivered","correlation":correlation}))
                .send()
        };
        assert_eq!(
            post("order-2").await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert!(!step().await.unwrap());
        if matches!(scenario, Scenario::Cancelled) {
            browser
                .http
                .post(format!("{url}/cancel"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            assert_eq!(
                post("order-1").await.unwrap().status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
            assert!(!step().await.unwrap());
            assert_eq!(
                sqlx::query_scalar::<_, String>(
                    "SELECT status FROM public.process_node_runs WHERE id=$1"
                )
                .bind(occurrence)
                .fetch_one(&pool)
                .await
                .unwrap(),
                "cancelled"
            );
            continue;
        }
        let receipt = json!({"run_id":run,"occurrence_id":occurrence,"node_key":"Wait"});
        assert_eq!(
            post("order-1")
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap(),
            receipt
        );
        if matches!(scenario, Scenario::Unrecorded) {
            // A well-formed wake left without its journal entry cannot advance a token.
            sqlx::query("DELETE FROM public.process_run_events WHERE run_id=$1 AND event_id=$2")
                .bind(run)
                .bind(format!("signal:{id}"))
                .execute(&pool)
                .await
                .unwrap();
            assert!(step().await.unwrap());
            assert!(!step().await.unwrap());
            assert!(sqlx::query_scalar::<_,bool>("SELECT status='error' AND error_code='invalid_event_receipt'
                AND NOT EXISTS(SELECT FROM public.process_node_runs WHERE run_id=$1 AND node_key='End')
                FROM public.process_runs WHERE id=$1")
                .bind(run).fetch_one(&pool).await.unwrap());
            continue;
        }
        let (a, b) = tokio::join!(step(), step());
        let completed = [a.unwrap(), b.unwrap()];
        assert!(completed.contains(&true));
        if completed.contains(&false) {
            assert!(step().await.unwrap());
        }
        assert!(!step().await.unwrap());
        assert_eq!(
            post("order-1")
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap(),
            receipt
        );
        let (output,count):(Value,i64)=sqlx::query_as(
            "SELECT n.output,(SELECT count(*) FROM public.process_node_runs e WHERE e.run_id=r.id AND e.node_key='End')
            FROM public.process_node_runs n JOIN public.process_runs r ON n.run_id=r.id
            WHERE n.id=$1 AND n.status='success' AND r.status='success'
            AND NOT (n.context ?| ARRAY['pending_waits','wake_receipt']) AND r.output->'order'=r.input->'order'")
            .bind(occurrence).fetch_one(&pool).await.unwrap();
        assert_eq!(count, 1);
        assert_eq!(output["kind"], "event");
        assert_eq!(
            output["event"],
            json!({"event_id":id,"name":"order.delivered","correlation":"order-1"})
        );
    }
    browser.close().await;
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_timer_keeps_one_deadline_across_pause_and_worker_recovery() {
    use crate::app::process::bpmn_linear_compiler::validation::authoring;
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(
        &pool,
        format!("process-timer-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let (agent, definition, _) = seed_definition(&pool, owner.id, &marker).await;
    let xml = authoring::prepare("timer", &json!({"graph":{
        "schema_version":"galaris.bpmn/v2", "variables":[],
        "nodes":[{"id":"s","kind":"start"},{"id":"wait","kind":"timer",
            "config":{"actor":"_launching_agent","delay_seconds":3600}},{"id":"e","kind":"end"}],
        "flows":[{"id":"a","source":"s","target":"wait"},{"id":"b","source":"wait","target":"e"}]
    }})).unwrap();
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition)
        .bind(xml)
        .execute(&pool)
        .await
        .unwrap();
    let browser = ControlServer::start(&pool).await;
    let token = owner.token(&browser.key);
    for cancel in [false, true] {
        let mut tx = pool.begin().await.unwrap();
        let run = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
            .await
            .unwrap().0;
        tx.commit().await.unwrap();
        let step = || scheduled_worker::step_selected(&pool, None, Some(run));
        for _ in 0..3 {
            assert!(step().await.unwrap());
        }
        let deadline = || {
            sqlx::query_scalar::<_, String>(
            "SELECT r.engine_metadata#>>'{native,timer_after}' FROM public.process_runs r
             JOIN public.process_node_runs n ON n.run_id=r.id AND n.node_key='wait'
             WHERE r.id=$1 AND n.status='waiting'
               AND n.context#>>'{pending_waits,0,due_at}'=r.engine_metadata#>>'{native,timer_after}'
               AND (r.engine_metadata#>>'{native,timer_after}')::timestamptz-n.started_at=interval '1 hour'",
        ).bind(run).fetch_one(&pool)
        };
        let due = deadline().await.unwrap();
        assert!(!step().await.unwrap());
        let url = format!("{}/internal/runs/{run}", browser.root);
        let control = |action: &str| {
            browser
                .http
                .post(format!("{url}/control"))
                .bearer_auth(&token)
                .json(&json!({"action":action}))
                .send()
        };
        control("pause").await.unwrap().error_for_status().unwrap();
        assert_eq!(deadline().await.unwrap(), due);
        // Model a worker returning after the persisted deadline, without a real sleep.
        sqlx::query(
            "WITH past AS (SELECT statement_timestamp()-interval '1 minute' AS due),
            shifted AS (UPDATE public.process_node_runs SET started_at=past.due-interval '1 hour',
                context=jsonb_set(context,'{pending_waits,0,due_at}',to_jsonb(past.due))
                FROM past WHERE run_id=$1 AND node_key='wait')
            UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
                '{native,timer_after}',to_jsonb(past.due)) FROM past WHERE id=$1",
        )
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
        assert!(!step().await.unwrap());
        if cancel {
            browser
                .http
                .post(format!("{url}/cancel"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
        } else {
            control("resume").await.unwrap().error_for_status().unwrap();
            assert!(step().await.unwrap());
            assert!(step().await.unwrap());
        }
        assert!(!step().await.unwrap());
        let (status, ends): (String, i64) = sqlx::query_as(
            "SELECT status, (SELECT count(*) FROM public.process_node_runs
                WHERE run_id=$1 AND node_key='e') FROM public.process_runs WHERE id=$1",
        )
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(status, if cancel { "cancelled" } else { "success" });
        assert_eq!(ends, if cancel { 0 } else { 1 });
    }
    // A past date fires once. A cycle with no remaining occurrences cannot
    // fire and must not be mistaken for an invalid date or a message wait.
    for (setting, fires) in [
        (json!({"date_variable":"when"}), true),
        (json!({"time_cycle":"R0/PT1S"}), false),
        (json!({"time_cycle":"R2/2000-01-01T00:00:00Z/P1M"}), false),
    ] {
        let xml = authoring::prepare("timer", &json!({"graph":{
            "schema_version":"galaris.bpmn/v2",
            "variables":[{"name":"when","type":"datetime","nullable":false,
                "default":{"type":"datetime","value":"2000-02-02T10:00:00+01:00"}}],
            "nodes":[{"id":"s","kind":"start","inputs":["when"]},
                     {"id":"wait","kind":"timer","inputs":["when"],"config":setting},
                     {"id":"e","kind":"end","outputs":["when"]}],
            "flows":[{"id":"one","source":"s","target":"wait"},{"id":"two","source":"wait","target":"e"}]
        }})).unwrap();
        sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
            .bind(definition)
            .bind(xml)
            .execute(&pool)
            .await
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let run = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
            .await
            .unwrap().0;
        tx.commit().await.unwrap();
        let step = || scheduled_worker::step_selected(&pool, None, Some(run));
        for _ in 0..3 {
            assert!(step().await.unwrap());
        }
        if fires {
            assert!(step().await.unwrap());
        } else {
            assert!(!step().await.unwrap());
            let url = format!("{}/internal/runs/{run}", browser.root);
            assert_eq!(browser.http.post(format!("{url}/events")).bearer_auth(&token)
                .json(&json!({"event_id":Uuid::new_v4(),"name":"order.delivered","correlation":"order-1"}))
                .send().await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert!(!step().await.unwrap());
            browser
                .http
                .post(format!("{url}/cancel"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
        }
        assert!(!step().await.unwrap());
        let (status, ends): (String, i64) = sqlx::query_as(
            "SELECT status, (SELECT count(*) FROM public.process_node_runs
                WHERE run_id=$1 AND node_key='e') FROM public.process_runs WHERE id=$1",
        )
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(status, if fires { "success" } else { "cancelled" });
        assert_eq!(ends, if fires { 1 } else { 0 });
    }
    browser.close().await;
}
