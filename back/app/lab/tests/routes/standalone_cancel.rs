use super::*;
use crate::app::process::scheduled_admission::admit;

const BPMN: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:g="https://galaris.ai/bpmn/v1"><process id="Garden" isExecutable="true">
    <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
      "variables":[{"name":"amount","type":"int","nullable":false,"default":{"type":"int","value":12}}]}
    </g:workflow></extensionElements>
    <startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables>
      <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></startEvent>
    <endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":["amount"]}</g:variables>
      <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></endEvent>
    <sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
    </process></definitions>"#;

pub(super) async fn exercise(
    pool: &PgPool,
    campaign: Uuid,
    agent: i32,
    cancel: impl AsyncFn(StatusCode) -> Value,
) {
    // An expired campaign
    // lease alone cannot prove that the linked Process has stopped.
    sqlx::query(
        "UPDATE lab_process_campaigns SET lease_until=now()-interval '1 minute' WHERE id=$1",
    )
    .bind(campaign)
    .execute(pool)
    .await
    .unwrap();
    cancel(StatusCode::CONFLICT).await;

    let mut tx = pool.begin().await.unwrap();
    let other: i32 = sqlx::query_scalar(
        "INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT user_id,title_id,$2,'Different','Launcher' FROM agents WHERE id=$1 RETURNING id",
    )
    .bind(agent)
    .bind(format!("other-{}", campaign.simple()))
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema)
         VALUES('galaris','Galaris','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let code = format!("garden-{}", campaign.simple());
    let definition:i32=sqlx::query_scalar(
        "WITH cfg AS (
            INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id
         ) INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,code,
                                         bpmn_xml,share_id,share_kind)
           SELECT $1,s.id,$2,'Synthetic live campaign',$2,$3,cfg.id,'process'
           FROM cfg CROSS JOIN services s WHERE s.code='galaris' RETURNING id"
    ).bind(agent).bind(&code).bind(BPMN).fetch_one(&mut *tx).await.unwrap();
    let mut runs = [
        admit(&mut tx, crate::app::process::scheduled_admission::Launch { agent, definition: definition, key: format!("event:calendar:{}", Uuid::new_v4()), requester: None, automatic: false })
            .await
            .unwrap().0,
        admit(&mut tx, crate::app::process::scheduled_admission::Launch { agent, definition: definition, key: format!("event:calendar:{}", Uuid::new_v4()), requester: None, automatic: false })
            .await
            .unwrap().0,
    ];
    runs.sort();
    sqlx::query("UPDATE lab_process_campaigns SET process_code=$2,status='failed' WHERE id=$1")
        .bind(campaign)
        .bind(code)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE lab_process_cases SET run_id=CASE WHEN position=1 THEN $2::uuid ELSE $3::uuid END,
         status='running' WHERE campaign_id=$1",
    )
    .bind(campaign)
    .bind(runs[0])
    .bind(runs[1])
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO lab_process_cases(id,campaign_id,position,input,status,evidence)
           VALUES(gen_random_uuid(),$1,3,'{}','queued','{}'),
                 (gen_random_uuid(),$1,4,'{}','success','{"prior":true}')"#,
    )
    .bind(campaign)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE process_runs SET launcher_agent_id=$2 WHERE id=$1")
        .bind(runs[1])
        .bind(other)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Denial on the second Process must also roll back the first stop.
    cancel(StatusCode::FORBIDDEN).await;
    let jobs = async |state: &str, job: &str| {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM process_runs r JOIN process_start_jobs j ON j.run_id=r.id
             WHERE r.id=ANY($1) AND r.status=$2 AND j.status=$3",
        )
        .bind(runs.as_slice())
        .bind(state)
        .bind(job)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    assert_eq!(jobs("queued", "pending").await, 2);
    sqlx::query("UPDATE process_runs SET launcher_agent_id=$2 WHERE id=$1")
        .bind(runs[1])
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();

    let (a, b) = tokio::join!(cancel(StatusCode::ACCEPTED), cancel(StatusCode::ACCEPTED));
    assert_eq!(a, b);
    assert_eq!(a["status"], "cancelled");
    assert_eq!(jobs("cancelled", "cancelled").await, 2);
    for (index, run) in runs.iter().enumerate() {
        let item = &a["items"][index];
        assert_eq!(item["run_id"], json!(run));
        assert_eq!(item["status"], "cancelled");
        assert_eq!(item["evidence"]["id"], json!(run));
    }
    assert_eq!(a["items"][2]["status"], "cancelled");
    assert_eq!(a["items"][3]["status"], "success");
    assert_eq!(a["items"][3]["evidence"], json!({"prior":true}));
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT lease_token IS NULL AND lease_until IS NULL AND updated_by IS NOT NULL
         FROM lab_process_campaigns WHERE id=$1"
        )
        .bind(campaign)
        .fetch_one(pool)
        .await
        .unwrap()
    );
}
