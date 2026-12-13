use super::*;
use std::collections::HashMap;

#[derive(sqlx::FromRow)]
struct Member {
    id: Uuid,
    agent: Option<i32>,
    parent: Option<Uuid>,
    lease: Option<Uuid>,
    run: Value,
    completed: bool,
    stable: bool,
    waiting: bool,
    process: Option<String>,
}

fn uuid(value: &Value) -> Option<Uuid> {
    Uuid::parse_str(value.as_str()?).ok()
}

fn receipt(run: &Value, cancellation: &Value) -> bool {
    cancellation["state"] == "confirmed"
        && uuid(&run["request_run_id"]).is_some()
        && run["request_run_id"] == cancellation["run_id"]
        && (cancellation["scope"] == "remote"
            || cancellation["scope"] == "local" && run["local_interrupt"] == true)
}

fn stopped(run: &Value, attempt: &Value) -> bool {
    if attempt["local_execution_stopped"] == true
        && (run.is_null() || run["local_interrupt"] == true)
    {
        return true;
    }
    uuid(&run["request_run_id"]).is_some()
        && attempt["agent_events"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|event| {
                matches!(event["kind"].as_str(), Some("run.completed" | "run.failed"))
                    && event["payload"]["execution_stopped"] == true
                    && event["identity"]["run_id"] == run["request_run_id"]
            })
}

pub(super) async fn evaluate(
    tx: &mut Tx<'_>,
    source: Uuid,
    state: &Value,
) -> Result<Decision, sqlx::Error> {
    let rows = sqlx::query_as::<_, Member>(
        "WITH RECURSIVE tree(id) AS (
           SELECT $1::uuid UNION SELECT w.id FROM public.work w JOIN tree t ON w.parent_id=t.id)
         SELECT w.id,w.agent_id AS agent,w.parent_id AS parent,w.lease_token AS lease,
                coalesce(w.data->'_agent_run_identity','null'::jsonb) AS run,
                w.status='SUCCESS' AS completed,
                w.deleted_at IS NULL AND w.goal_id IS NULL AND w.status IN ('SUCCESS','ERROR')
                AND (w.data->'awaiting_reply' IS NULL OR w.data->'awaiting_reply'='null'::jsonb
                   OR coalesce(w.data#>>'{awaiting_reply,kind}'='process',false)) AS stable,
                w.data->'awaiting_reply' IS NOT NULL AND w.data->'awaiting_reply'<>'null'::jsonb AS waiting,
                w.data#>>'{awaiting_reply,run_id}' AS process
         FROM public.work w JOIN tree t ON t.id=w.id ORDER BY w.id FOR UPDATE OF w"
    ).bind(source).fetch_all(&mut **tx).await?;
    let ids = rows.iter().map(|m| m.id).collect::<Vec<_>>();
    // New children committed while taking the parent locks must not escape
    // this pass. Further FK inserts now wait for the outcome of our transaction.
    let grew = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.work WHERE parent_id=ANY($1) AND NOT(id=ANY($1)))",
    )
    .bind(&ids)
    .fetch_one(&mut **tx)
    .await?;
    if grew || rows.is_empty() || rows.iter().any(|m| !m.stable) {
        return Ok(Decision::Conflict);
    }
    let mut records = HashMap::new();
    if let Some(members) = state.get("members") {
        let Some(members) = members.as_array().filter(|list| list.len() == rows.len()) else {
            return Ok(Decision::Conflict);
        };
        for member in members {
            let Some(id) = uuid(&member["work_id"]) else {
                return Ok(Decision::Conflict);
            };
            if records.insert(id, member).is_some() {
                return Ok(Decision::Conflict);
            }
        }
    } else {
        if rows
            .iter()
            .any(|m| m.waiting || m.lease.is_some() && m.id != source)
        {
            return Ok(Decision::Conflict);
        }
        records.insert(source, state);
    }
    let mut attempts = Vec::new();
    let mut processes = Vec::new();
    let mut waiting = false;
    for member in &rows {
        if !state["members"].is_array() && member.id != source {
            continue;
        }
        let Some(record) = records.get(&member.id).copied() else {
            return Ok(Decision::Conflict);
        };
        if state["members"].is_array()
            && (record["agent_id"] != json!(member.agent)
                || record["parent_id"] != json!(member.parent))
            || record["run"] != member.run
            || member.id == source
                && (state["run"] != member.run || state["lease_token"] != record["lease_token"])
            || member.lease.is_some() && member.lease != uuid(&record["lease_token"])
            || (record["completed"] == true) != member.completed
        {
            return Ok(Decision::Conflict);
        }
        if member.waiting {
            let Some(run) = member
                .process
                .as_deref()
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                return Ok(Decision::Conflict);
            };
            processes.push((member.id, run));
        }
        if member.lease.is_some() {
            waiting = true;
        } else if !member.completed
            && !(member.run.is_null() && record["lease_token"].is_null())
            && !receipt(&member.run, &record["cancellation"])
        {
            attempts.push((member, record));
        }
    }
    if waiting || crate::app::process::replacement::blocked(tx, &ids, &processes).await? {
        return Ok(Decision::Pending);
    }
    if attempts.is_empty() {
        return Ok(Decision::Confirmed);
    }
    let mut targets = Vec::new();
    let mut leases = Vec::new();
    let mut identities = Vec::new();
    for (member, record) in &attempts {
        let lease = uuid(&record["lease_token"]);
        if lease.is_none() && !record["lease_token"].is_null() {
            return Ok(Decision::Conflict);
        }
        targets.push(member.id);
        leases.push(lease);
        identities.push(uuid(&member.run["attempt_id"]));
    }
    let proofs:HashMap<_,_> = sqlx::query_as::<_,(Uuid,Value)>(
        "SELECT a.work_id,jsonb_build_object('local_execution_stopped',a.data->'local_execution_stopped',
                                            'agent_events',a.data->'agent_events')
         FROM public.work_attempts a
         JOIN unnest($1::uuid[],$2::uuid[],$3::uuid[]) AS expected(work_id,token,attempt)
           ON a.work_id=expected.work_id AND (a.lease_token=expected.token
             OR (expected.token IS NULL AND a.id=expected.attempt))
         WHERE a.finished_at IS NOT NULL ORDER BY a.work_id FOR SHARE OF a"
    ).bind(&targets).bind(&leases).bind(&identities).fetch_all(&mut **tx).await?.into_iter().collect();
    for (member, _) in attempts {
        if !proofs
            .get(&member.id)
            .is_some_and(|data| stopped(&member.run, data))
        {
            return Ok(Decision::Pending);
        }
    }
    Ok(Decision::Confirmed)
}
