use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    role: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('document','Document','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(pool).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='document' RETURNING id")
        .bind(agent).fetch_one(pool).await?;
    sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','personal')").bind(account).execute(pool).await?;
    let files:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='file_sharing' RETURNING id").bind(agent).fetch_one(pool).await?;
    let added=sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='DOCUMENT_ACCESS' ON CONFLICT DO NOTHING")
        .bind(role).execute(pool).await?.rows_affected();
    let run = Uuid::new_v4();
    let batch = Uuid::new_v5(&run, b"document-batch:2");
    let request = json!({"purpose":"document.analysis","agent_id":agent,"schema_version":"galaris.protocol-inference-request/v1"});
    sqlx::query(
        "INSERT INTO llm_inferences(id,request,status,generation,event_sequence,created_at)
        VALUES($1,$2,'queued',1,0,now())",
    )
    .bind(batch)
    .bind(request)
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO llm_inference_attempts(id,inference_id,number,status) VALUES(gen_random_uuid(),$1,1,'queued')")
        .bind(batch).execute(pool).await?;
    sqlx::query("INSERT INTO llm_document_analyses(id,agent_id,input,status,checkpoint,created_at,updated_at)
        VALUES($1,$2,$3,'running',$4,now(),now())").bind(run).bind(agent)
        .bind(json!({"uri":format!("document://{}",Uuid::new_v4()),"question":"Private prompt"}))
        .bind(json!({"completed_batches":2,"pending_inference":batch,"observations":["one","two"]})).execute(pool).await?;
    let call = |meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"document_analysis_cancel","arguments":{"run_id":run},"_meta":meta}),
        )
    };
    let pending = response(call(json!({})), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    assert_eq!(
        meta["galaris.authorization/v1"]["status"], "pending",
        "{pending}"
    );
    let ticket = meta["galaris.authorization/v1"]["request_id"]
        .as_str()
        .unwrap();
    let state = || {
        sqlx::query_scalar::<_, String>("SELECT status FROM llm_document_analyses WHERE id=$1")
            .bind(run)
            .fetch_one(pool)
    };
    assert_eq!(state().await?, "running");
    assert_eq!(
        response(
            client
                .post(format!("{approvals}/{ticket}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true})),
            StatusCode::OK
        )
        .await["accepted"],
        true
    );
    let done = response(call(meta.clone()), StatusCode::OK).await;
    assert_eq!(
        done["result"]["structuredContent"],
        json!({"analysis_id":run,"run_id":run,"status":"cancelled"}),
        "{done}"
    );
    assert_eq!(
        response(call(meta.clone()), StatusCode::OK).await["result"],
        done["result"]
    );
    let preserved:bool=sqlx::query_scalar("SELECT a.status='cancelled' AND a.output->'completed_batches'='2'::jsonb
        AND a.checkpoint->'observations'=$3 AND i.status='stopped'
        AND (SELECT count(*) FROM llm_inference_commands WHERE inference_id=i.id AND action='stop')=1
        FROM llm_document_analyses a JOIN llm_inferences i ON i.id=$2 WHERE a.id=$1")
        .bind(run).bind(batch).bind(json!(["one","two"])).fetch_one(pool).await?;
    assert!(preserved);
    // A second cancellation has already stopped its batch but its converter
    // is still active. The standalone worker may settle it after lease expiry.
    let other = Uuid::new_v4();
    sqlx::query("INSERT INTO llm_document_analyses(id,agent_id,input,status,checkpoint,created_at,updated_at,lease_token,lease_expires_at)
        SELECT $2,agent_id,input,'cancelling',checkpoint-'pending_inference',now(),now(),gen_random_uuid(),now()+interval '1 hour'
        FROM llm_document_analyses WHERE id=$1")
        .bind(run).bind(other).execute(pool).await?;
    use crate::app::mcp::execution_port::analysis_read::drain_cancellations;
    assert_eq!(drain_cancellations(pool).await?, 0);
    sqlx::query(
        "UPDATE llm_document_analyses SET lease_expires_at=now()-interval '1 hour',
        dispatch=jsonb_build_object('authorization_permit',gen_random_uuid()) WHERE id=$1",
    )
    .bind(other)
    .execute(pool)
    .await?;
    assert_eq!(drain_cancellations(pool).await?, 0);
    sqlx::query("UPDATE llm_document_analyses SET dispatch='{}' WHERE id=$1")
        .bind(other)
        .execute(pool)
        .await?;
    assert_eq!(drain_cancellations(pool).await?, 1);
    assert_eq!(drain_cancellations(pool).await?, 0);
    assert_eq!(sqlx::query("DELETE FROM llm_document_analyses WHERE id=$1 AND status='cancelled' AND authorization_settled
        AND lease_token IS NULL AND output->'completed_batches'='2'::jsonb")
        .bind(other).execute(pool).await?.rows_affected(),1);
    sqlx::query("DELETE FROM llm_document_analyses WHERE id=$1")
        .bind(run)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
        .bind(Uuid::parse_str(ticket).unwrap())
        .execute(pool)
        .await?;
    super::analyze::exercise(pool, client, url, token, agent, role, session, approvals).await?;
    sqlx::query("DELETE FROM connection_params WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(files)
        .execute(pool)
        .await?;
    if added > 0 {
        sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=(SELECT id FROM privileges WHERE code='DOCUMENT_ACCESS')").bind(role).execute(pool).await?;
    }
    Ok(())
}
