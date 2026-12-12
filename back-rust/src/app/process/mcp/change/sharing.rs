use super::*;
use crate::app::{
    agent::share_directory::directory,
    share::{Kind, Policy, UpdateError},
};

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
) -> Result<Value, InferenceError> {
    let target = integer(&args["target_agent_id"])?;
    if target == agent {
        return Err(DENIED);
    }
    let code = args["process_code"].as_str().ok_or(INVALID)?;
    // Bind both the revision of the shared policy and the parent definition.
    sqlx::query_scalar("SELECT jsonb_build_object('eligible',true,'id',d.id,'owner',d.agent_id,'share',d.share_id,
        'lock',d.lock_version,'revision',c.revision,'recipient',a.id,'generation',a.authorization_version)
        FROM public.process_definitions d JOIN public.share_configs c ON c.id=d.share_id AND c.deleted_at IS NULL AND c.resource_kind='process'
        JOIN public.agents a ON a.id=$3 AND a.deleted_at IS NULL
        WHERE d.code=$1 AND d.agent_id=$2 AND d.bpmn_xml IS NOT NULL AND d.deleted_at IS NULL
        FOR UPDATE OF d,c NOWAIT FOR SHARE OF a NOWAIT")
        .bind(code).bind(agent).bind(target).fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)
}
pub(super) async fn apply(
    tx: &mut Tx<'_>,
    manager: i32,
    args: &Value,
    before: &Value,
) -> Result<Value, InferenceError> {
    let target = integer(&before["recipient"])?;
    let owner = integer(&before["owner"])?;
    let lock = integer(&before["lock"])?;
    let id = integer(&before["id"])?;
    let share: Uuid = serde_json::from_value(before["share"].clone()).map_err(|_| DENIED)?;
    let policy = Policy::read(tx, share, "process")
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let directory = directory(tx).await.map_err(storage)?;
    let state = policy.state(&directory, Some((Kind::Agent, owner)), true, lock);
    let access = match args["access"].as_str() {
        Some("edit") => Some(true),
        Some("read") => Some(false),
        Some("none") => None,
        _ => return Err(INVALID),
    };
    policy
        .set_agent(tx, &state, target, access)
        .await
        .map_err(|error| match error {
            UpdateError::Database(cause) => database(cause),
            _ => DENIED,
        })?;
    if sqlx::query("UPDATE public.process_definitions SET lock_version=lock_version+1,updated_by=$2,updated_at=clock_timestamp()
        WHERE id=$1 AND agent_id=$3 AND lock_version=$4 AND deleted_at IS NULL")
        .bind(id).bind(manager).bind(owner).bind(lock).execute(&mut **tx).await.map_err(storage)?.rows_affected()!=1{return Err(DENIED)}
    Ok(
        json!({"process_code":args["process_code"],"agent_id":target,"can_write":access==Some(true),"revoked":access.is_none()}),
    )
}
