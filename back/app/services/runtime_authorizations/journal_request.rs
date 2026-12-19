//! One-use claims in the Python-issued journal. The stable operation key and
//! both snapshots must survive a change of backend between proposal and claim.
use super::*;
use crate::app::services::runtime_permissions;

pub(super) async fn propose(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<Action>,
) -> Response {
    if !input.valid() {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    // Acquire the owner quota lock before live_assignment takes its shared lock.
    let (agent, _, _) = credentials(&headers, &mut tx).await?;
    sqlx::query("SELECT u.id FROM users u JOIN agents a ON a.user_id=u.id WHERE a.id=$1 AND u.is_active FOR NO KEY UPDATE OF u")
        .bind(agent).fetch_optional(&mut *tx).await?.ok_or_else(forbidden)?;
    let (scope, key, snapshot) = journal_scope(&state, &headers, &mut tx).await?;
    let secret = headers["x-galaris-run-context"]
        .to_str()
        .map_err(|_| forbidden())?;
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split_whitespace().nth(1))
        .ok_or_else(forbidden)?;
    let mut args = json!(input.arguments);
    args.sort_all_objects();
    let plain = args.to_string();
    if [secret, bearer]
        .iter()
        .any(|s| input.name.contains(*s) || plain.contains(*s))
    {
        return Err(invalid());
    }
    let (target, revision): (String, String) =
        sqlx::query_as("SELECT target_ref,target_revision FROM runtime_run_grants WHERE id=$1")
            .bind(scope.id)
            .fetch_one(&mut *tx)
            .await?;
    let operation = fingerprint(
        key,
        json!([
            scope.agent_id,
            "openai_messages",
            scope.context_key,
            format!("{}:{}:{}", scope.id, input.session, input.callback_key),
            "runtime",
            "tool",
            input.name,
            null
        ]),
    )?;
    let configuration = fingerprint(
        key,
        json!({"grant":scope.id,"target":target,"revision":revision,
        "session":input.session,"context_snapshot":snapshot,"runtime_grant":scope.id}),
    )?;
    let signature = fingerprint(key, args)?;
    // Serialize across agents of one owner, including a Python producer.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('galaris-service-approval-owner:'||$1::integer::text,0))")
        .bind(scope.owner).execute(&mut *tx).await?;
    let permission =
        runtime_permissions::matching(&mut tx, key, scope.agent_id, &input.name).await?;
    if matches!(permission, Some((_, false))) {
        return Err(forbidden());
    }
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM service_action_authorizations WHERE operation_key=$1 FOR UPDATE",
    )
    .bind(&operation)
    .fetch_optional(&mut *tx)
    .await?;
    let id=if let Some(id)=existing {id} else if let Some(id)=sqlx::query_scalar(
        "SELECT id FROM service_action_authorizations WHERE runtime_grant_id=$1 AND source='runtime'
         AND agent_id=$2 AND capability_name=$3 AND fingerprint=$4 AND configuration_fingerprint=$5
         AND policy_version=$6 AND mode='ask' AND policy_source='software' AND status='denied'
         AND created_at>clock_timestamp()-interval '24 hours' LIMIT 1")
        .bind(scope.id).bind(scope.agent_id).bind(&input.name).bind(&signature).bind(&configuration)
        .bind(scope.version).fetch_optional(&mut *tx).await? {id} else {
        let digest=runtime_permissions::current_digest(&mut tx,key,scope.agent_id).await?.ok_or_else(forbidden)?;
        let id=Uuid::new_v4();
        let changed=sqlx::query("INSERT INTO service_action_authorizations
            (id,operation_key,agent_id,approver_user_id,runtime_grant_id,runtime_grant_ref,source,capability_kind,
             capability_name,runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,status,
             policy_version,encrypted_arguments,preview,notification_due_at,remember_configuration_fingerprint,
             runtime_permission_id,decision_source,decided_at)
            SELECT $1,$2,$3,$4,$5,$5::uuid::text,'runtime','tool',$6,'openai_messages',$7,$8,$9,'software','ask',
               CASE WHEN $13::uuid IS NULL THEN 'pending' ELSE 'approved' END,$10,$11,'openai_messages: '||$6,
               clock_timestamp(),$12,$13,CASE WHEN $13 IS NOT NULL THEN 'runtime_policy' END,
               CASE WHEN $13 IS NOT NULL THEN clock_timestamp() END
            WHERE (SELECT count(*) FROM service_action_authorizations WHERE agent_id=$3 AND status IN ('pending','approved','executing','outcome_unknown'))<50
              AND (SELECT count(*) FROM service_action_authorizations WHERE approver_user_id=$4 AND status IN ('pending','approved','executing','outcome_unknown'))<200")
            .bind(id).bind(operation).bind(scope.agent_id).bind(scope.owner).bind(scope.id).bind(&input.name)
            .bind(&scope.context_key).bind(&signature).bind(&configuration).bind(scope.version)
            .bind(key.encrypt(&plain)).bind(digest).bind(permission.map(|p|p.0)).execute(&mut *tx).await?;
        if changed.rows_affected()!=1{return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS,"Authorization unavailable"))}
        crate::core::websocket::notify(&mut tx, "approval.request", None, serde_json::Value::Null).await?;
        id
    };
    let (mut status,valid,expired):(String,bool,bool)=sqlx::query_as(
        "SELECT status, fingerprint=$3 AND configuration_fingerprint=$4 AND policy_version=$5
           AND approver_user_id=$6 AND policy_source='software' AND mode='ask'
           AND (runtime_permission_id IS NULL OR runtime_permission_id IS NOT DISTINCT FROM $7)
           AND (status<>'approved' OR (decision_source='human' OR (decision_source='runtime_policy' AND runtime_permission_id IS NOT NULL)) IS TRUE),
           expires_at IS NOT NULL AND expires_at<=clock_timestamp()
         FROM service_action_authorizations WHERE id=$1 AND runtime_grant_id=$2 AND source='runtime'
         AND runtime='openai_messages' AND context_key=$8 AND agent_id=$9 AND capability_name=$10 FOR UPDATE")
        .bind(id).bind(scope.id).bind(signature).bind(configuration).bind(scope.version).bind(scope.owner)
        .bind(permission.map(|p|p.0)).bind(&scope.context_key).bind(scope.agent_id).bind(&input.name)
        .fetch_optional(&mut *tx).await?.ok_or_else(forbidden)?;
    let mut claimed = false;
    if matches!(status.as_str(), "pending" | "approved") && (!valid || expired) {
        status = if expired { "expired" } else { "invalidated" }.into();
        sqlx::query("UPDATE service_action_authorizations SET status=$2,encrypted_arguments=NULL,notification_due_at=NULL,
            finished_at=clock_timestamp(),wake_due_at=clock_timestamp() WHERE id=$1")
            .bind(id).bind(&status).execute(&mut *tx).await?;
    } else if status == "approved" {
        // A poll or an approval may not release a suspended worker. Require a
        // live resumed attempt strictly bound to this grant and decision.
        claimed = sqlx::query(include_str!("claim.sql"))
            .bind(id)
            .bind(scope.id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 1;
        status = if claimed { "executing" } else { "pending" }.into();
    }
    tx.commit().await?;
    if status == "pending" {
        Ok(Json(json!({"request_id":id,"status":status})))
    } else {
        Ok(Json(
            json!({"request_id":id,"status":status,"claimed":claimed}),
        ))
    }
}
