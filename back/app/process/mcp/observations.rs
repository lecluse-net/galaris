//! Authorization of authenticated Process snapshots. Never recompute durations,
//! reload payloads or require the original sort order during delivery.
use super::super::run_access::LOCKED_NATIVE_ACL;
use super::*;
use uuid::Uuid;

fn rows(value: &Value, list: bool) -> Result<&[Value], InferenceError> {
    if list {
        value.as_array().map(Vec::as_slice).ok_or(DENIED)
    } else {
        Ok(std::slice::from_ref(value))
    }
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>,
    agent: i32,
    op: Op,
    args: &Map<String, Value>,
    result: &Value,
    connection: Option<i32>,
    metric_runs: Option<&[Uuid]>,
) -> Result<(), InferenceError> {
    let (personal, members) = access(tx, agent, op, connection).await?;
    let selected = args
        .get("agent_id")
        .filter(|v| !v.is_null())
        .map(integer)
        .transpose()?;
    if let Some(id) = selected
        && members.as_ref().is_some_and(|group| !group.contains(&id))
    {
        return Err(DENIED);
    }
    let target = |key| args.get(key).ok_or(DENIED);
    let allowed = match op {
        Op::Engines | Op::Validate => true,
        Op::List | Op::Get => {
            let ids = rows(result, op == Op::List)?
                .iter()
                .map(|r| integer(&r["id"]))
                .collect::<Result<Vec<_>, _>>()?;
            if op == Op::Get && ids != [integer(target("process_id")?)?] {
                return Err(DENIED);
            }
            let visible = sqlx::query_scalar::<_, i32>(
                "SELECT d.id FROM public.process_definitions d WHERE d.id=ANY($1)
                   AND d.deleted_at IS NULL AND ($2::integer[] IS NULL OR d.agent_id=ANY($2))
                   AND ($3::integer IS NULL OR d.agent_id=$3) ORDER BY d.id FOR SHARE OF d",
            )
            .bind(&ids)
            .bind(members)
            .bind(selected)
            .fetch_all(&mut **tx)
            .await
            .map_err(storage)?;
            visible.len() == ids.len()
        }
        Op::RunList | Op::RunGet => {
            let ids = rows(result, op == Op::RunList)?
                .iter()
                .map(|r| run_id(&r["id"]))
                .collect::<Result<Vec<_>, _>>()?;
            if op == Op::RunGet && ids != [run_id(target("run_id")?)?] {
                return Err(DENIED);
            }
            let visible = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
                "{PRINCIPALS} SELECT r.id FROM public.process_runs r
                 LEFT JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
                 WHERE r.deleted_at IS NULL AND r.id=ANY($1)
                   AND ($6::int[] IS NULL OR r.launcher_agent_id=ANY($6))
                   AND ($7::int IS NULL OR r.launcher_agent_id=$7)
                   AND ($8 OR d.deleted_at IS NULL)
                   AND (NOT $9 OR r.engine_code<>'galaris' OR (d.deleted_at IS NULL AND {LOCKED_NATIVE_ACL}))
                 ORDER BY r.id FOR SHARE OF r"
            ))).bind(&ids).bind(None::<i32>).bind(false).bind(agent).bind(false)
              .bind(members).bind(selected).bind(op == Op::RunGet).bind(personal)
              .fetch_all(&mut **tx).await.map_err(storage)?;
            visible.len() == ids.len()
        }
        Op::History => {
            let code = target("process_code")?.as_str().ok_or(DENIED)?;
            sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(format!(
                "{PRINCIPALS} SELECT d.id FROM public.process_definitions d {SHARE_CONFIG}
                 WHERE d.deleted_at IS NULL AND d.code=$1 AND d.bpmn_xml IS NOT NULL
                  AND ($6::integer[] IS NULL OR d.agent_id=ANY($6) OR {LOCKED_NATIVE_ACL}) FOR SHARE OF d"
            ))).bind(code).bind(None::<i32>).bind(false).bind(agent).bind(false).bind(members)
                .fetch_optional(&mut **tx).await.map_err(storage)?.is_some()
        }
        Op::Children | Op::Occurrence | Op::Metrics => {
            let root = run_id(target("run_id")?)?;
            let mut ids = std::collections::BTreeSet::from([root]);
            if op == Op::Metrics {
                if let Some(observed) = metric_runs {
                    if !observed.contains(&root) {
                        return Err(DENIED);
                    }
                    ids.extend(observed);
                }
            } else if op == Op::Children {
                for child in rows(&result["items"], true)? {
                    ids.insert(run_id(&child["id"])?);
                }
            } else {
                let node = run_id(target("occurrence_id")?)?;
                if run_id(&result["id"])? != node || sqlx::query_scalar::<_, Uuid>(
                    "SELECT id FROM public.process_node_runs WHERE id=$1 AND run_id=$2 FOR SHARE"
                ).bind(node).bind(root).fetch_optional(&mut **tx).await.map_err(storage)?.is_none() {
                    return Err(DENIED);
                }
                for attempt in rows(&result["attempts"], true)? {
                    if !attempt["child_run_id"].is_null() {
                        ids.insert(run_id(&attempt["child_run_id"])?);
                    }
                }
            }
            let delegated = if personal { Some(Vec::new()) } else { members };
            let ids = ids.into_iter().collect::<Vec<_>>();
            let visible = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
                "{PRINCIPALS} SELECT r.id FROM public.process_runs r
                 LEFT JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
                 WHERE r.id=ANY($1) AND r.deleted_at IS NULL AND (r.id<>$7 OR r.engine_code='galaris')
                   AND ($6::integer[] IS NULL OR r.launcher_agent_id=ANY($6)
                       OR (d.deleted_at IS NULL AND {LOCKED_NATIVE_ACL}))
                 ORDER BY r.id FOR SHARE OF r"
            ))).bind(&ids).bind(None::<i32>).bind(false).bind(agent).bind(false)
              .bind(delegated).bind(root).fetch_all(&mut **tx).await.map_err(storage)?;
            visible.len() == ids.len()
        }
    };
    allowed.then_some(()).ok_or(DENIED)
}
