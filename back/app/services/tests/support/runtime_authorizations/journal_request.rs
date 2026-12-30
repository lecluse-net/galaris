//! One-use claims in the Python-issued journal. The stable operation key and
//! both snapshots must survive a change of backend between proposal and claim.
use super::*;
use crate::app::services::authorization_read::notifications;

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
    let (agent, token, secret) = credentials(&headers, &mut tx).await?;
    let owner = crate::app::agent::lock_quota_owner(&mut tx, agent)
        .await?.ok_or_else(forbidden)?;
    let key = state.encryption.as_deref().ok_or_else(forbidden)?;
    let (scope, snapshot) = runtime_grants::journal::validate(&mut tx, key, secret, agent, token)
        .await?.filter(|(scope, _)| scope.assignment.owner == owner).ok_or_else(forbidden)?;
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
    let operation = fingerprint(
        key,
        json!([
            scope.assignment.agent_id,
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
        json!({"grant":scope.id,"target":scope.target_ref,"revision":scope.target_revision,
        "session":input.session,"context_snapshot":snapshot,"runtime_grant":scope.id}),
    )?;
    let signature = fingerprint(key, args)?;
    let proposal = Proposal::prepare(
        &mut tx, key, &scope, &input, (operation, signature, configuration), Protocol::Journal,
    ).await?;
    let (id, status, claimed) = proposal.journal(&mut tx, key, &plain).await?;
    tx.commit().await?;
    if status == "pending" {
        Ok(Json(json!({"request_id":id,"status":status})))
    } else {
        Ok(Json(
            json!({"request_id":id,"status":status,"claimed":claimed}),
        ))
    }
}

impl Proposal<'_> {
    async fn journal(
        &self,
        tx: &mut Tx<'_>,
        key: &Encryption,
        plain: &str,
    ) -> Result<(Uuid, String, bool), ApiError> {
        let assignment = &self.scope.assignment;
        // An exact operation always wins over a prior denial with the same
        // fingerprint. A mismatched operation is forbidden, never a new action.
        let prior: Option<(Uuid, String, bool, bool, bool)> = sqlx::query_as(
            "SELECT id,status,
                (runtime_grant_id=$2 AND source='runtime' AND runtime='openai_messages'
                 AND context_key=$8 AND agent_id=$9 AND capability_name=$10) IS TRUE AS bound,
                (fingerprint=$3 AND configuration_fingerprint=$4 AND policy_version=$5
                 AND approver_user_id=$6 AND policy_source='software' AND mode='ask'
                 AND (runtime_permission_id IS NULL OR runtime_permission_id IS NOT DISTINCT FROM $7)
                 AND (status<>'approved' OR decision_source='human'
                     OR (decision_source='runtime_policy' AND runtime_permission_id IS NOT NULL))) IS TRUE AS valid,
                expires_at IS NOT NULL AND expires_at<=clock_timestamp() AS expired
             FROM public.service_action_authorizations WHERE id=COALESCE(
                (SELECT id FROM public.service_action_authorizations WHERE operation_key=$1),
                (SELECT id FROM public.service_action_authorizations WHERE runtime_grant_id=$2 AND source='runtime'
                    AND agent_id=$9 AND capability_name=$10 AND fingerprint=$3 AND configuration_fingerprint=$4
                    AND policy_version=$5 AND mode='ask' AND policy_source='software' AND status='denied'
                    AND created_at>clock_timestamp()-interval '24 hours' LIMIT 1))
             FOR UPDATE",
        )
        .bind(&self.operation)
        .bind(self.scope.id)
        .bind(&self.signature)
        .bind(&self.configuration)
        .bind(assignment.version)
        .bind(assignment.owner)
        .bind(self.permission)
        .bind(&self.scope.context_key)
        .bind(assignment.agent_id)
        .bind(&self.action.name)
        .fetch_optional(&mut **tx)
        .await?;
        let id = match prior {
            Some((_, _, false, _, _)) => return Err(forbidden()),
            Some((id, status, _, valid, expired)) => {
                if matches!(status.as_str(), "pending" | "approved") && (!valid || expired) {
                    let terminal = if expired { "expired" } else { "invalidated" };
                    sqlx::query(
                        "UPDATE public.service_action_authorizations
                         SET status=$2,encrypted_arguments=NULL,notification_due_at=NULL,
                             finished_at=clock_timestamp(),wake_due_at=clock_timestamp() WHERE id=$1",
                    )
                    .bind(id)
                    .bind(terminal)
                    .execute(&mut **tx)
                    .await?;
                    notifications::changed(tx).await?;
                    return Ok((id, terminal.into(), false));
                }
                if status != "approved" {
                    return Ok((id, status, false));
                }
                id
            }
            None => {
                let id = self.insert(tx, key.encrypt(plain), Protocol::Journal).await?;
                if self.permission.is_none() {
                    return Ok((id, "pending".into(), false));
                }
                id
            }
        };
        // A poll or an approval may not release a suspended worker. Require a
        // live resumed attempt strictly bound to this grant and decision.
        let claimed = sqlx::query(include_str!("../../../runtime_authorizations/claim.sql"))
            .bind(id)
            .bind(self.scope.id)
            .execute(&mut **tx)
            .await?
            .rows_affected() == 1;
        let status = if claimed { "executing" } else { "pending" };
        Ok((id, status.into(), claimed))
    }
}
