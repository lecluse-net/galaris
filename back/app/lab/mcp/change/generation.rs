//! Reserve a paid request before leaving the transaction. An interrupted
//! generation never causes an automatic second provider call for the same key.
use super::super::process_dataset;
use super::*;
use crate::app::{connection::capabilities, lab::process_campaign::generate::delegated};
const OP: Op = Op::GenerateDataset;
const DENY: InferenceError = InferenceError::Forbidden;
pub(super) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["code","title","invocation_key"],"properties":{
        "code":{"type":"string","minLength":1},"title":{"type":"string","minLength":1,"maxLength":300},
        "invocation_key":{"type":"string","minLength":1,"maxLength":200},"instructions":{"type":"string","maxLength":6000,"default":""},
        "count":{"type":"integer","minimum":1,"maximum":20,"default":8}}})
}

pub(in crate::app::lab) async fn authorized(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    let pair:Option<(i32,i32)>=sqlx::query_as("SELECT r.connection_id,r.service_id FROM service_action_authorizations r
        JOIN agents a ON a.id=r.agent_id AND a.user_id=r.approver_user_id AND a.authorization_version=r.policy_version AND a.deleted_at IS NULL
        JOIN connections c ON c.id=r.connection_id AND c.active AND c.agent_id=a.id AND c.service_id=r.service_id
        JOIN services s ON s.id=r.service_id AND s.code='lab'
        WHERE r.id=$1 AND r.agent_id=$2 AND r.approver_user_id=$3 AND r.status='executing'
        AND r.capability_name=$4 AND r.decision_source='human' AND r.mode='ask'
        AND (r.expires_at IS NULL OR r.expires_at>clock_timestamp()) FOR SHARE OF r,a,c")
        .bind(id).bind(agent).bind(user).bind(OP.tool().name).fetch_optional(&mut **tx).await?;
    let Some((account, service)) = pair else {
        return Ok(false);
    };
    capabilities::lock_service_policy_read(tx, service).await?;
    match capabilities::resolve(tx, account, service, OP.tool().capability()).await {
        Ok(policy) => Ok(policy.effective_state == capabilities::State::Ask),
        Err(capabilities::Error::Storage(e)) => Err(e),
        _ => Ok(false),
    }
}

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    args: &Value,
) -> Result<Value, InferenceError> {
    let prior = receipt(tx, agent, OP, args).await?;
    if let Some(value) = prior.as_ref().filter(|v| v.get("dataset_id").is_some()) {
        return process_dataset::snapshot(tx, agent, args, Some(value)).await;
    }
    process_dataset::destination(tx, agent, args, None).await?;
    Ok(delegated::prepare(tx, agent, user, args).await?.proof())
}

pub(crate) enum Job {
    Generate(Box<delegated::Plan>),
    Replay(Value),
}

pub(crate) async fn reserve(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    work: Option<Uuid>,
    args: &Value,
    approval: Uuid,
) -> Result<Job, InferenceError> {
    if let Some(prior) = receipt(tx, agent, OP, args).await? {
        if prior.get("dataset_id").is_none() {
            return Err(DENY);
        }
        return Ok(Job::Replay(prior));
    }
    let plan = delegated::prepare(tx, agent, user, args).await?;
    sqlx::query(
        "INSERT INTO lab_commands(id,agent_id,work_id,action,invocation_key,fingerprint,response)
        VALUES($1,$2,$3,$4,$5,$6,'{}')",
    )
    .bind(approval)
    .bind(agent)
    .bind(work)
    .bind(OP.tool().name)
    .bind(key(args)?)
    .bind(digest(OP, args)?)
    .execute(&mut **tx)
    .await
    .map_err(storage)?;
    Ok(Job::Generate(Box::new(plan)))
}

pub(crate) async fn publish(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Option<Uuid>,
    args: &Value,
    approval: Uuid,
    cases: Value,
) -> Result<Value, InferenceError> {
    let mut draft = args.clone();
    draft["cases"] = cases;
    let value = process_dataset::create(tx, agent, work, &draft).await?;
    let saved=sqlx::query("UPDATE lab_commands SET response=$3 WHERE id=$1 AND agent_id=$2 AND response='{}' AND deleted_at IS NULL")
        .bind(approval).bind(agent).bind(&value).execute(&mut **tx).await.map_err(storage)?;
    if saved.rows_affected() != 1 {
        return Err(DENY);
    }
    Ok(value)
}
