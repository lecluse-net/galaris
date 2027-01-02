use super::*;
#[cfg(galaris_server)]
use crate::app::process::{run_router::tests::seed_run, sharing_router::tests::user};
#[cfg(galaris_server)]
use sqlx::Acquire;

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_signal_delivery_preserves_scope_deadline_order_and_one_receipt()
-> Result<()> {
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let marker = format!("signal-{}", Uuid::new_v4().simple());
    let owner = user(&pool, &marker, true).await.0;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (
        INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id
    ) INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
      SELECT $1,$2,id,'Synthetic','Broadcast' FROM title RETURNING id",
    )
    .bind(&marker)
    .bind(owner)
    .fetch_one(&pool)
    .await?;
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(id,label,ai,cost,agent_id) VALUES($1,'Signal fixture',false,0,$2)",
    )
    .bind(work)
    .bind(agent)
    .execute(&pool)
    .await?;
    let (_, source) = seed_run(&pool, agent, work, true).await;
    let (_, target) = seed_run(&pool, agent, work, true).await;
    let mut tx = pool.begin().await?;
    let (emitter, receiver) = (Uuid::new_v4(), Uuid::new_v4());
    let reference = json!({"namespace":"urn:synthetic","id":"ready"});
    let pending = json!({"pending_waits":[{"node_key":"catch","signal_ref":reference,"payload_type":"int"},
        {"node_key":"timeout","due_at":"2020-01-02T00:00:00Z"}]});
    sqlx::query("UPDATE public.process_runs SET status='waiting',engine_metadata=$2 WHERE id=$1")
        .bind(target)
        .bind(json!({"native":{"wait_refresh_at":"2020-01-02T00:00:00Z"}}))
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status,context)
        VALUES($1,$2,'send','send','success','{}'),($3,$4,'choice','choice','waiting',$5)",
    )
    .bind(emitter)
    .bind(source)
    .bind(receiver)
    .bind(target)
    .bind(&pending)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.process_signal_deliveries(id,source_occurrence_id,emission_index,
        target_occurrence_id,target_node_key,reference,payload,emitted_at)
        SELECT gen_random_uuid(),$1,n,$2,'catch',$3,jsonb_build_object('type','int','value',n),'2020-01-01T00:00:00Z'
        FROM generate_series(1,0,-1) n")
        .bind(emitter).bind(receiver).bind(&reference).execute(&mut *tx).await?;
    for statement in [
        "UPDATE public.process_runs SET requester_user_id=(SELECT user_id FROM public.agents WHERE id=launcher_agent_id) WHERE id=$1",
        "UPDATE public.process_definitions SET owner_user_id=(SELECT user_id FROM public.agents WHERE id=agent_id),agent_id=NULL WHERE id=(SELECT process_id FROM public.process_runs WHERE id=$1)",
        "UPDATE public.process_runs SET status='cancelled' WHERE id=$1",
        "UPDATE public.process_signal_deliveries SET emitted_at='2020-01-02T00:00:00Z' WHERE target_occurrence_id IN (SELECT id FROM public.process_node_runs WHERE run_id=$1)",
    ] {
        let mut attempt = tx.begin().await?;
        sqlx::query(statement)
            .bind(target)
            .execute(&mut *attempt)
            .await?;
        assert_eq!(deliver(&mut attempt, Some(receiver)).await?, Some(false));
        attempt.rollback().await?;
    }
    assert_eq!(deliver(&mut tx, Some(receiver)).await?, Some(true));
    assert_eq!(deliver(&mut tx, Some(receiver)).await?, Some(false));
    assert_eq!(deliver(&mut tx, Some(receiver)).await?, None);
    let outcomes: Vec<bool> = sqlx::query_scalar(
        "SELECT accepted FROM public.process_signal_deliveries
        WHERE target_occurrence_id=$1 AND settled_at IS NOT NULL ORDER BY emission_index",
    )
    .bind(receiver)
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(outcomes, vec![true, false]);
    let wake:Value=sqlx::query_scalar("SELECT n.context->'wake_receipt' FROM public.process_node_runs n
        JOIN public.process_runs r ON r.id=n.run_id WHERE n.id=$1 AND r.engine_metadata#>>'{native,wait_refresh_at}' IS NULL")
        .bind(receiver).fetch_one(&mut *tx).await?;
    assert_eq!(wake["event"]["payload"]["value"], 0);
    assert_eq!(wake["node_key"], "catch");
    assert_eq!(
        acceptance::accept(
            &mut tx,
            target,
            &wake["event"],
            &[],
            Some(receiver),
            Utc::now()
        )
        .await?,
        Some(receiver)
    );
    let event_count:i64=sqlx::query_scalar("SELECT count(*) FROM public.process_run_events WHERE run_id=$1 AND event_type='run.signal.received'")
        .bind(target).fetch_one(&mut *tx).await?;
    assert_eq!(event_count, 1);
    tx.rollback().await
}

const SIGNAL_SCOPE: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
        xmlns:p="urn:synthetic:alarm" targetNamespace="urn:synthetic:alarm">
        <signal id="Proceed" name="Proceed"/>
        <process id="monitor" isExecutable="true">
          <startEvent id="begin"/>
          <intermediateCatchEvent id="pause"><timerEventDefinition>
            <timeDuration>PT1H</timeDuration>
          </timerEventDefinition></intermediateCatchEvent>
          <endEvent id="expired"/>
          <subProcess id="dispatch" triggeredByEvent="true">
            <startEvent id="received" isInterrupting="false"><signalEventDefinition signalRef="p:Proceed"/></startEvent>
            <endEvent id="completed"/>
            <sequenceFlow id="ack" sourceRef="received" targetRef="completed"/>
          </subProcess>
          <sequenceFlow id="arm" sourceRef="begin" targetRef="pause"/>
          <sequenceFlow id="normal" sourceRef="pause" targetRef="expired"/>
        </process>
    </definitions>"#;

#[test]
fn signal_scope_edit_preserves_namespace_and_both_interruption_modes() {
    let source = SIGNAL_SCOPE;
    let mut model = profile::model(source).unwrap();
    assert_eq!(
        profile::execution(source).unwrap()["nodes"][1]["config"]["interrupt"]["interrupting"],
        false
    );
    let graph = &mut model["graph"];
    graph["nodes"][3]["body"]["nodes"][0]["start_interrupting"] = json!(true);
    let saved = profile::edit(source, graph).unwrap();
    let (plan, snapshot) = crate::app::process::execution_plan::Plan::compile(&saved).unwrap();
    assert!(plan.signal_transition("pause").is_some());
    assert_eq!(
        snapshot["nodes"][1]["config"]["signal_ref"],
        json!({"id":"Proceed","namespace":"urn:synthetic:alarm"})
    );
    assert_eq!(snapshot["nodes"][1]["config"]["interrupt"]["seconds"], 3600);
    assert!(profile::execution(&saved.replace("p:Proceed", "p:Absent")).is_none());
    graph["nodes"][2]["title"] = json!("Another end");
    assert!(profile::edit(source, graph).is_none());
}

#[test]
fn signal_chain_keeps_each_declaration_and_long_timer() {
    let source = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
        xmlns:p="urn:synthetic:alarm" targetNamespace="urn:synthetic:alarm">
        <signal id="Proceed"/><signal id="Cancel"/>
        <process id="monitor" isExecutable="true">
        <startEvent id="begin"/>
        <intermediateCatchEvent id="pause"><timerEventDefinition>
          <timeDuration>P9D</timeDuration>
        </timerEventDefinition></intermediateCatchEvent>
        <intermediateCatchEvent id="one"><signalEventDefinition signalRef="p:Proceed"/></intermediateCatchEvent>
        <intermediateCatchEvent id="two"><signalEventDefinition signalRef="p:Cancel"/></intermediateCatchEvent>
        <intermediateCatchEvent id="three"><signalEventDefinition signalRef="Proceed"/></intermediateCatchEvent>
        <endEvent id="expired"><signalEventDefinition signalRef="p:Cancel"/></endEvent>
        <sequenceFlow id="arm" sourceRef="begin" targetRef="pause"/>
        <sequenceFlow id="first" sourceRef="pause" targetRef="one"/>
        <sequenceFlow id="second" sourceRef="one" targetRef="two"/>
        <sequenceFlow id="third" sourceRef="two" targetRef="three"/>
        <sequenceFlow id="last" sourceRef="three" targetRef="expired"/>
        </process>
    </definitions>"#.replace("urn:synthetic:alarm",&format!("urn:synthetic:{}","a".repeat(2200)));
    let (plan, snapshot) = crate::app::process::execution_plan::Plan::compile(&source).unwrap();
    assert!(plan.signal_transition("three").is_some());
    assert_eq!(
        snapshot["nodes"][2]["config"]["signal_ref"]["id"],
        "Proceed"
    );
    assert_eq!(snapshot["nodes"][3]["config"]["signal_ref"]["id"], "Cancel");
    assert_eq!(
        snapshot["nodes"][5]["config"]["emit_signal"]["id"],
        "Cancel"
    );
    assert!(profile::execution(&source.replace("p:Cancel", "p:Absent")).is_none());
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_noninterrupting_signals_preserve_the_original_deadline() -> Result<()> {
    use crate::app::process::{
        run_router::tests::operation_fixture, scheduled_admission, scheduled_worker,
    };
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
    let (_, _, agent, definition) = operation_fixture(&pool).await;
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition)
        .bind(SIGNAL_SCOPE.replace("PT1H", "P9D"))
        .execute(&pool)
        .await?;
    let mut tx = pool.begin().await?;
    let run =
        scheduled_admission::admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
            .await
            .unwrap().0;
    tx.commit().await?;
    let step = || scheduled_worker::step_selected(&pool, None, Some(run));
    for _ in 0..3 {
        assert!(step().await?);
    }
    assert!(!step().await?);
    let waiting = "SELECT id,context#>>'{pending_waits,0,due_at}' FROM public.process_node_runs
                 WHERE run_id=$1 AND node_key='pause' AND status='waiting'";
    let (node, due): (Uuid, String) = sqlx::query_as(waiting).bind(run).fetch_one(&pool).await?;
    assert!(due.parse::<DateTime<Utc>>().unwrap() > Utc::now() + chrono::TimeDelta::days(8));
    let mut tx = pool.begin().await?;
    for _ in 0..2 {
        let signal = json!({"signal_ref":{"id":"Proceed","namespace":"urn:synthetic:alarm"},"event_id":Uuid::new_v4()});
        for _ in 0..2 {
            assert_eq!(accept_signal(&mut tx, run, &signal, &[]).await?, Some(node));
        }
    }
    tx.commit().await?;
    for _ in 0..2 {
        assert!(step().await?);
    }
    assert!(!step().await?);
    assert_eq!(
        sqlx::query_as::<_, (Uuid, String)>(waiting)
            .bind(run)
            .fetch_one(&pool)
            .await?,
        (node, due)
    );
    let receipts: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(DISTINCT context#>>'{signal,event_id}'),
         count(*) FILTER(WHERE node_key='completed'),count(DISTINCT admission_order)
         FROM public.process_node_runs WHERE run_id=$1 AND status='success'
         AND node_key IN ('received','completed')",
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(receipts, (2, 2, 4));
    Ok(())
}
