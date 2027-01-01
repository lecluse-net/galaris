//! Authorization of authenticated Process snapshots. Never recompute durations,
//! reload payloads or require the original sort order during delivery.
use crate::app::process::persistence::mcp as statements;
use super::*;
use uuid::Uuid;

fn rows(value: &Value, list: bool) -> Result<&[Value], CapabilityError> {
    if list {
        value.as_array().map(Vec::as_slice).ok_or(DENIED)
    } else {
        Ok(std::slice::from_ref(value))
    }
}

pub async fn authorize_observation(
    tx: &mut Tx<'_>,
    agent: i32,
    op: Op,
    args: &Map<String, Value>,
    result: &Value,
    scope: (bool, Option<Vec<i32>>),
    metric_runs: Option<&[Uuid]>,
) -> Result<(), CapabilityError> {
    let (personal, members) = scope;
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
                statements::AUTHORIZE_OBSERVATION_SELECT_DEFINITIONS,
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
            let visible = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(statements::authorize_observation_select_runs())).bind(&ids).bind(None::<i32>).bind(false).bind(agent).bind(false)
              .bind(members).bind(selected).bind(op == Op::RunGet).bind(personal)
              .fetch_all(&mut **tx).await.map_err(storage)?;
            visible.len() == ids.len()
        }
        Op::History => {
            let code = target("process_code")?.as_str().ok_or(DENIED)?;
            sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(statements::authorize_observation_select_definitions())).bind(code).bind(None::<i32>).bind(false).bind(agent).bind(false).bind(members)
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
                    statements::AUTHORIZE_OBSERVATION_SELECT_NODE_RUNS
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
            let visible = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(statements::authorize_observation_select_runs_2())).bind(&ids).bind(None::<i32>).bind(false).bind(agent).bind(false)
              .bind(delegated).bind(root).fetch_all(&mut **tx).await.map_err(storage)?;
            visible.len() == ids.len()
        }
    };
    allowed.then_some(()).ok_or(DENIED)
}
