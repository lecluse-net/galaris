use super::*;
#[cfg(galaris_server)]
use crate::{
    app::process::{scheduled_worker, sharing_router::tests::user},
    core::{database, settings::Settings},
};

#[cfg(galaris_server)]
pub(in crate::app::process) async fn fixture(pool: &PgPool, xml: &str) -> (i32, i32, i32) {
    let code = format!("signal-{}", Uuid::new_v4().simple());
    let owner = user(pool, &code, true).await;
    let agent:i32=sqlx::query_scalar("WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO public.agents(code,user_id,title_id,first_name,last_name) SELECT $1,$2,id,'Synthetic','Process' FROM title RETURNING id")
        .bind(&code).bind(owner.0).fetch_one(pool).await.unwrap();
    let (definition,service)=sqlx::query_as::<_,(i32,i32)>(
        "WITH config AS (INSERT INTO public.share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id)
         INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
         SELECT $1,s.id,$2,'Fixture',$2,$3,config.id,'process' FROM config,public.services s WHERE s.code='galaris' RETURNING id,service_id"
    ).bind(agent).bind(&code).bind(xml).fetch_one(pool).await.unwrap();
    (agent, definition, service)
}

const XML: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:local="urn:trigger" targetNamespace="urn:trigger">
    <signal id="Released" name="Release recorded"/>
    <signalEventDefinition id="release_event" signalRef="local:Released"/>
    <process id="receive" isExecutable="true">
        <startEvent id="manual"/><endEvent id="other"/>
        <sequenceFlow id="manualPath" sourceRef="manual" targetRef="other"/>
        <startEvent id="bySignal"><eventDefinitionRef>local:release_event</eventDefinitionRef></startEvent>
        <endEvent id="done"/><sequenceFlow id="path" sourceRef="bySignal" targetRef="done"/>
    </process>
</definitions>"#;

#[test]
fn selects_the_addressed_entry_and_preserves_a_payload() {
    let event = json!({"start_signal":{"signal_ref":{"id":"Released","namespace":"urn:trigger"},
        "payload":{"type":"string","value":"example"}}});
    let graph = projection::select(XML, Some("bySignal"), &event)
        .unwrap()
        .graph()
        .unwrap();
    assert_eq!(graph["nodes"][0]["id"], "bySignal");
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
    assert!(projection::select(XML, Some("manual"), &event).is_err());
    let graph = projection::select(XML, None, &Value::Null)
        .unwrap()
        .graph()
        .unwrap();
    assert_eq!(graph["nodes"][0]["id"], "manual");
    let xml = XML.replace(
        r#"<eventDefinitionRef>local:release_event</eventDefinitionRef>"#,
        "",
    );
    assert!(projection::select(&xml, None, &Value::Null).is_err());
    for id in ["manual", "bySignal"] {
        let graph = projection::select(&xml, Some(id), &Value::Null)
            .unwrap()
            .graph()
            .unwrap();
        assert_eq!(graph["nodes"][0]["id"], id);
        assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
    }
    let shared = xml.replace(r#"targetRef="other""#, r#"targetRef="done""#);
    for id in ["manual", "bySignal"] {
        let graph = projection::select(&shared, Some(id), &Value::Null)
            .unwrap()
            .graph()
            .unwrap();
        assert_eq!(graph["nodes"][1]["id"], "done");
        assert_eq!(graph["flows"].as_array().unwrap().len(), 1);
    }
    let xml = XML
        .replace(r#"targetRef="done""#, r#"targetRef="delay""#)
        .replace(
            r#"<endEvent id="done"/>"#,
            r#"<intermediateCatchEvent id="delay"><timerEventDefinition>
        <timeDuration>PT1S</timeDuration></timerEventDefinition></intermediateCatchEvent>
        <sequenceFlow id="last" sourceRef="delay" targetRef="done"/><endEvent id="done"/>"#,
        );
    let graph = projection::select(&xml, Some("bySignal"), &event)
        .unwrap()
        .graph()
        .unwrap();
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 3);
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin and BPMN schemas"]
async fn postgres_process_signal_starts_rechecks_owner_entry_and_delivers_once()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let (agent, target, _) = fixture(&pool, XML).await;
    let (_, foreign, _) = fixture(&pool, XML).await;
    let source = Uuid::new_v4();
    let occurrence = Uuid::new_v4();
    sqlx::query("WITH source AS (
        INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status)
        VALUES($1,$2,$3,'galaris',$1::uuid::text,'synthetic','success') RETURNING id)
        INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status)
        SELECT $4,id,'publish',1,'success' FROM source")
        .bind(source).bind(target).bind(agent).bind(occurrence).execute(&pool).await?;
    let id = Uuid::new_v4();
    let reference = json!({"id":"Released","namespace":"urn:trigger"});
    sqlx::query(
        "INSERT INTO public.process_signal_start_deliveries
        (id,source_occurrence_id,target_process_id,target_node_key,reference,emitted_at)
        VALUES ($1,$2,$3,'bySignal',$5,now()),(gen_random_uuid(),$2,$3,'manual',$5,now()),
            (gen_random_uuid(),$2,$4,'bySignal',$5,now())",
    )
    .bind(id)
    .bind(occurrence)
    .bind(target)
    .bind(foreign)
    .bind(&reference)
    .execute(&pool)
    .await?;
    let payload = json!({"type":"int","value":42});
    sqlx::query("UPDATE public.process_signal_start_deliveries SET payload=$2 WHERE id=$1")
        .bind(id)
        .bind(&payload)
        .execute(&pool)
        .await?;
    let (mut a, mut b) = (None, None);
    let (x, y) = tokio::try_join!(batch(&pool, &mut a), batch(&pool, &mut b))?;
    assert_eq!(x + y, 1);
    let run = sqlx::query_scalar::<_, Uuid>(
        "SELECT target_run_id FROM public.process_signal_start_deliveries WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.process_signal_start_deliveries
        WHERE source_occurrence_id=$1 AND settled_at IS NOT NULL AND target_run_id IS NULL"
        )
        .bind(occurrence)
        .fetch_one(&pool)
        .await?,
        2
    );
    for _ in 0..3 {
        assert!(scheduled_worker::step_selected(&pool, None, Some(run)).await?);
    }
    let snapshot = sqlx::query_scalar::<_, Value>(
        "SELECT launch_snapshot FROM public.process_runs
        WHERE id=$1 AND status='success' AND idempotency_key=$2",
    )
    .bind(run)
    .bind(format!("bpmn-signal:{id}"))
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        snapshot["start_signal"],
        json!({"event_id":id,"signal_ref":reference,"payload":payload})
    );
    assert_eq!(snapshot["definition"]["xml"], XML);
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT node_key FROM public.process_node_runs
        WHERE run_id=$1 ORDER BY admission_order"
        )
        .bind(run)
        .fetch_all(&pool)
        .await?,
        ["bySignal", "done"]
    );
    let mut tx = pool.begin().await?;
    assert_eq!(
        admit(
            &mut tx,
            agent,
            None,
            target,
            "bySignal",
            &format!("bpmn-signal:{id}"),
            snapshot["start_signal"].clone(),
            None
        )
        .await
        .unwrap(),
        Some(run)
    );
    tx.commit().await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.process_run_events
        WHERE run_id=$1 AND event_type='run.signal.started'"
        )
        .bind(run)
        .fetch_one(&pool)
        .await?,
        1
    );
    Ok(())
}
