use super::*;
use crate::{app::goal::commands::lock_scheduled_target, core::crypto::Encryption};

const XML: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:g="https://galaris.ai/bpmn/v1"><process id="Process" isExecutable="true">
    <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn","variables":[]}</g:workflow></extensionElements>
    <startEvent id="Start"><extensionElements><g:variables>{"inputs":[],"outputs":[]}</g:variables>
      <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></startEvent>
    <endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":[]}</g:variables>
      <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></endEvent>
    <sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
    </process></definitions>"#;

pub(in crate::app::goal) async fn verify(
    pool: &PgPool,
    agent: i32,
    requester: i32,
    connection: i32,
    encryption: &Encryption,
) -> Result<(), sqlx::Error> {
    let goal = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema)
        VALUES('galaris','Galaris','','{}'),('n8n','n8n','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await?;
    let definition:i32=sqlx::query_scalar("WITH share AS (
        INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id)
        INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
        SELECT $1,s.id,$2,'Synthetic Goal check',$2,$3,share.id,'process' FROM services s CROSS JOIN share
        WHERE s.code='galaris' RETURNING id")
        .bind(agent).bind(format!("check-{}",goal.simple())).bind(XML).fetch_one(pool).await?;
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES ($1,'document')")
        .bind(goal)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO documents
        (id,share_id,share_kind,title,provider_code,resource_id,content_hash,owner_agent_id,content)
        VALUES ($1,$1,'document','Synthetic Goal tracking','native',$1::uuid::text,
                'synthetic',$2,'<p>Synthetic tracking</p>')",
    )
    .bind(goal)
    .bind(agent)
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO goals (id,agent_id,requester_user_id,referrer_type,referrer_connection_id,
        referrer_user_id,referrer_platform,title,description,tracking_document_id,process_definition_id,next_cycle_at)
        VALUES ($1,$2,$3,'MESSENGER',$4,$5,'internal','Synthetic inventory','<p>Verify inventory</p>',$1,$6,now())")
        .bind(goal).bind(agent).bind(requester).bind(connection).bind(format!("user:{requester}")).bind(definition).execute(pool).await?;

    // A failure in the downstream calendar attachment must roll back the start job as well.
    let mut tx = pool.begin().await?;
    let locked = lock_scheduled_target(&mut tx, goal).await?.unwrap();
    let cycle = Uuid::new_v4();
    use crate::app::goal::cycle_event::{Cycle, Receipt, Target};
    let due = || Cycle {
        goal,
        cycle,
        agent: locked.agent_id,
        target: Target::Process {
            definition: locked.process_definition_id.unwrap(),
            requester: locked.requester_user_id,
        },
        effect: Default::default(),
    };
    let Receipt::Process(aborted, _) = due().emit(pool, &mut tx, encryption).await? else {
        panic!("expected a scheduled Process")
    };
    assert!(matches!(due().emit(pool, &mut tx, encryption).await?, Receipt::Process(id, _) if id == aborted));
    tx.rollback().await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM process_runs WHERE id=$1)
           OR EXISTS(SELECT FROM process_start_jobs WHERE run_id=$1)"
        )
        .bind(aborted)
        .fetch_one(pool)
        .await?
    );

    for sequence in [1i32, 2] {
        sqlx::query("UPDATE goals SET next_cycle_at=now() WHERE id=$1")
            .bind(goal)
            .execute(pool)
            .await?;
        calendar::advance_one(pool, encryption, goal).await?;
        calendar::advance_one(pool, encryption, goal).await?;
        let run:Uuid=sqlx::query_scalar("SELECT r.id FROM goal_cycles c JOIN process_runs r ON r.id=c.process_run_reference
            JOIN process_start_jobs j ON j.run_id=r.id
            WHERE c.goal_id=$1 AND c.sequence=$2 AND c.work_id IS NULL AND c.process_run_engine='galaris'
             AND r.idempotency_key='goal-cycle:'||c.id::text AND r.requester_user_id=$3 AND j.status='pending'")
            .bind(goal).bind(sequence).bind(requester).fetch_one(pool).await?;
        assert!(!finish_one(pool, Some(goal)).await?);
        if sequence == 2 {
            sqlx::query("UPDATE process_definitions SET archived=true WHERE id=$1")
                .bind(definition)
                .execute(pool)
                .await?;
        }
        for _ in 0..6 {
            if !crate::app::process::advance_lab_run(pool, run).await? {
                break;
            }
        }
        assert!(finish_one(pool, Some(goal)).await?);
        assert!(!finish_one(pool, Some(goal)).await?);
        assert!(sqlx::query_scalar::<_,bool>("SELECT c.status='DECIDED' AND c.verdict='CONTINUE'
             AND c.process_finished_at=r.finished_at AND g.next_cycle_at=r.finished_at+interval '1 hour'
             AND CASE WHEN $2=1 THEN r.status='success' AND c.error IS NULL
               ELSE r.status='error' AND r.error_code='goal_process_unavailable' AND c.error=g.last_error END
            FROM goal_cycles c JOIN goals g ON g.id=c.goal_id JOIN process_runs r ON r.id=c.process_run_reference
            WHERE g.id=$1 AND c.sequence=$2").bind(goal).bind(sequence).fetch_one(pool).await?);
    }
    sqlx::query("UPDATE goals SET next_cycle_at=now() WHERE id=$1")
        .bind(goal)
        .execute(pool)
        .await?;
    calendar::advance_one(pool, encryption, goal).await?;
    assert!(sqlx::query_scalar::<_,bool>("SELECT status='ERROR' AND last_error IS NOT NULL AND
       (SELECT count(*) FROM goal_cycles WHERE goal_id=$1)=2 AND NOT EXISTS(SELECT FROM work WHERE goal_id=$1)
       FROM goals WHERE id=$1").bind(goal).fetch_one(pool).await?);
    let external: i32 = sqlx::query_scalar(
        "WITH share AS (
           INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id)
         INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
         SELECT $1,s.id,$2,'Synthetic Goal external',share.id,'process'
         FROM services s CROSS JOIN share WHERE s.code='n8n' RETURNING id",
    )
    .bind(agent)
    .bind(goal.simple().to_string())
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "UPDATE goals SET status='ACTIVE',process_definition_id=$2,next_cycle_at=now() WHERE id=$1",
    )
    .bind(goal)
    .bind(external)
    .execute(pool)
    .await?;
    calendar::advance_one(pool, encryption, goal).await?;
    let run: Uuid = sqlx::query_scalar(
        "SELECT process_run_reference FROM goal_cycles WHERE goal_id=$1
      AND sequence=3 AND process_run_engine='n8n'",
    )
    .bind(goal)
    .fetch_one(pool)
    .await?;
    let mut tx = pool.begin().await?;
    use crate::app::process::scheduled_admission::check_scheduled_delivery;
    sqlx::query("UPDATE goals SET deleted_at=now() WHERE id=$1")
        .bind(goal).execute(&mut *tx).await?;
    assert!(check_scheduled_delivery(&mut tx, run).await.unwrap());
    sqlx::query("UPDATE process_definitions SET archived=true WHERE id=$1")
        .bind(external)
        .execute(&mut *tx)
        .await?;
    assert!(!check_scheduled_delivery(&mut tx, run).await.unwrap());
    sqlx::query("UPDATE goals SET deleted_at=NULL WHERE id=$1")
        .bind(goal).execute(&mut *tx).await?;
    sqlx::query("UPDATE process_start_jobs SET status='cancelled' WHERE run_id=$1")
        .bind(run)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE process_runs SET status='cancelled',finished_at=now() WHERE id=$1")
        .bind(run)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE goals SET status='COMPLETED',next_cycle_at=NULL WHERE id=$1")
        .bind(goal)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    assert!(finish_one(pool, Some(goal)).await?);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT verdict='STOP' AND error IS NOT NULL
       FROM goal_cycles WHERE process_run_reference=$1"
        )
        .bind(run)
        .fetch_one(pool)
        .await?
    );
    Ok(())
}
