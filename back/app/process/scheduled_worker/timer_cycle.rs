//! The scope is the sole waiting occurrence. Each due boundary updates its
//! frontier and any resulting join/split in the same locked run transaction.
use super::*;
use super::super::bpmn_linear_compiler::timer_cycle::Schedule;
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, VecDeque};

#[derive(serde::Deserialize, serde::Serialize, Default)]
struct Cursor {
    #[serde(default)]
    counts: BTreeMap<String, i64>,
    #[serde(default)]
    inner_start: Option<Uuid>,
    // Resume old snapshots that kept every unconsumed id. New firings
    // derive their identity from the scope, input and ordinal.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    queues: BTreeMap<String, VecDeque<Uuid>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next: Option<i64>,
}

fn occurrence(scope: Uuid, key: &str, ordinal: i64) -> Uuid {
    Uuid::new_v5(&scope, format!("{key}:{ordinal}").as_bytes())
}

impl Cursor {
    fn restore(&mut self, schedule: &Schedule) -> Option<()> {
        if let Some(total) = self.next.take() {
            // Previous versions supported one join and no direct branches.
            let inputs = schedule.joins.values().next()?;
            let backlog = self.queues.values().try_fold(0i64, |sum, queue| {
                sum.checked_add(i64::try_from(queue.len()).ok()?)
            })?;
            let consumed = total.checked_sub(backlog)?;
            let width = i64::try_from(inputs.len()).ok()?;
            (consumed >= 0 && consumed % width == 0).then_some(())?;
            for key in inputs {
                let left = self.queues.get(key).map_or(0, VecDeque::len);
                self.counts.insert(
                    key.clone(),
                    (consumed / width).checked_add(i64::try_from(left).ok()?)?,
                );
            }
        }
        Some(())
    }

    fn group(&mut self, scope: Uuid, inputs: &[String], ordinal: i64) -> Option<Vec<Uuid>> {
        if inputs
            .iter()
            .any(|key| self.counts.get(key).copied().unwrap_or_default() < ordinal)
        {
            return None;
        }
        Some(
            inputs
                .iter()
                .map(|key| {
                    self.queues
                        .get_mut(key)
                        .and_then(VecDeque::pop_front)
                        .unwrap_or_else(|| occurrence(scope, key, ordinal))
                })
                .collect(),
        )
    }

    fn balanced(&self, inputs: &[String]) -> bool {
        let mut counts = inputs
            .iter()
            .map(|key| self.counts.get(key).copied().unwrap_or_default());
        let Some(first) = counts.next() else {
            return false;
        };
        counts.all(|count| count == first)
    }
}

pub(super) enum Progress {
    Wait(Next),
    Done(i64),
    Invalid,
}

pub(super) async fn complete(
    db: &mut PgConnection,
    run: Uuid,
    key: &str,
    order: &mut i64,
    context: Value,
) -> Result<Uuid, sqlx::Error> {
    record(db, run, key, order, context, Uuid::new_v4()).await
}

async fn record(db: &mut PgConnection, run: Uuid, key:&str, order:&mut i64, context: Value, id: Uuid) -> Result<Uuid,sqlx::Error> {
    *order = order.checked_add(1).ok_or_else(|| sqlx::Error::Protocol("Process admission order exceeds bigint".into()))?;
    sqlx::query("INSERT INTO public.process_node_runs
        (id,run_id,node_key,occurrence,admission_order,status,context,started_at,finished_at)
        VALUES ($1,$2,$3,$4,$5,'success',$6,statement_timestamp(),statement_timestamp())")
        .bind(id).bind(run).bind(key).bind(id.to_string()).bind(*order).bind(context)
        .execute(&mut *db).await?;
    event(db, run, &format!("node:{id}:success"), "native","node.completed",
        json!({"node":key,"occurrence":id})).await?;
    Ok(id)
}

pub(super) async fn advance(
    db: &mut PgConnection,
    run: Uuid,
    node: &Node,
    schedule: &Schedule,
    native: &mut Value,
    context: &mut Value,
) -> Result<Progress, sqlx::Error> {
    let mut cursor = if !node.started && !node.waiting {
        Cursor::default()
    } else if node.started && node.waiting && context["wake_receipt"].is_null() {
        let Ok(cursor) = serde_json::from_value::<Cursor>(context["timer_cursor"].clone()) else {
            return Ok(Progress::Invalid)
        };
        cursor
    } else {
        return Ok(Progress::Invalid)
    };
    let Some(mut order) = native["frontier_sequence"].as_i64().filter(|n| *n >= node.admission_order) else {
        return Ok(Progress::Invalid)
    };
    let (anchor, now): (DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "SELECT coalesce(started_at,statement_timestamp()), statement_timestamp()
         FROM public.process_node_runs WHERE id=$1")
        .bind(node.id).fetch_one(&mut *db).await?;
    if cursor.restore(schedule).is_none() {
        return Ok(Progress::Invalid);
    }
    let Some(until) = schedule.deadline(anchor) else {
        return Ok(Progress::Invalid);
    };
    if !node.started
        && let Some(start) = &schedule.inner_start
    {
        cursor.inner_start = Some(
            complete(
                db,
                run,
                start,
                &mut order,
                json!({"body_path":[schedule.scope],"token_predecessors":[node.id]}),
            )
            .await?,
        );
    }
    // Consume a single occurrence per locked transaction, even if the
    // complete schedule became due during a long outage.
    let Some(next) = schedule.next(anchor, until, &cursor.counts) else {
        return Ok(Progress::Invalid);
    };
    if let Some((at, key)) = next
        && at <= now
    {
        let count = cursor.counts.entry(key.to_owned()).or_default();
        let Some(ordinal) = count.checked_add(1) else {
            return Ok(Progress::Invalid);
        };
        *count = ordinal;
        let id = occurrence(node.id, key, ordinal);
        record(
            db,
            run,
            key,
            &mut order,
            json!({"body_path":[],"token_predecessors":[node.id],"due_at":at}),
            id,
        )
        .await?;
        let mut sources = vec![(key, id)];
        for (gateway, inputs) in &schedule.joins {
            if inputs.iter().any(|id| id == key)
                && let Some(group) = cursor.group(node.id, inputs, ordinal)
            {
                let join = complete(
                    db,
                    run,
                    gateway,
                    &mut order,
                    json!({"body_path":[],"token_predecessors":group}),
                )
                .await?;
                sources.push((gateway.as_str(), join));
            }
        }
        for (source, predecessor) in sources {
            for (flow,end) in schedule.branches.get(source).into_iter().flatten() {
                complete(db, run, end, &mut order,
                    json!({"body_path":[],"token_predecessors":[predecessor],"incoming_flow":flow})).await?;
            }
        }
    }
    let Some(next) = schedule.next(anchor, until, &cursor.counts) else {
        return Ok(Progress::Invalid);
    };
    let due = next.map_or(until, |(time, _)| time);
    if next.is_none() && due <= now {
        if schedule
            .joins
            .values()
            .any(|inputs| !cursor.balanced(inputs))
        {
            return Ok(Progress::Invalid);
        }
        let previous = cursor.inner_start.unwrap_or(node.id);
        let timer = complete(
            db,
            run,
            &schedule.timer,
            &mut order,
            json!({"body_path":[schedule.scope],"token_predecessors":[previous],"due_at":due}),
        )
        .await?;
        if let Some(end) = &schedule.inner_end {
            complete(
                db,
                run,
                end,
                &mut order,
                json!({"body_path":[schedule.scope],"token_predecessors":[timer]}),
            )
            .await?;
        }
        if let Some(map) = context.as_object_mut() {
            map.remove("pending_waits");
            map.remove("timer_cursor");
        }
        if let Some(map) = native.as_object_mut() { map.remove("timer_after"); }
        return Ok(order.checked_add(1).map_or(Progress::Invalid, Progress::Done));
    }
    context["timer_cursor"] = json!(cursor);
    native["frontier_sequence"] = json!(order);
    arm(db, run, node, native, context, anchor, due).await?;
    Ok(Progress::Wait(Next::After(
        (due - now).to_std().unwrap_or_default(),
    )))
}

async fn arm(
    db: &mut PgConnection,
    run: Uuid,
    node: &Node,
    native: &mut Value,
    context: &mut Value,
    anchor: DateTime<Utc>,
    due: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    context["pending_waits"] = json!([{"node_key":node.node_key,"due_at":due}]);
    native["timer_after"] = json!(due);
    sqlx::query(
        "UPDATE public.process_node_runs SET status='waiting',started_at=$2,context=$3 WHERE id=$1",
    )
    .bind(node.id)
    .bind(anchor)
    .bind(&*context)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',$2),
        updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(run)
    .bind(&*native)
    .execute(&mut *db)
    .await?;
    realtime::updated(db, run, Status::Running).await
}

pub(super) async fn single(
    db: &mut PgConnection,
    run: Uuid,
    node: &Node,
    config: &BTreeMap<String, Value>,
    data: &Value,
    native: &mut Value,
    context: &mut Value,
) -> Result<Progress, sqlx::Error> {
    if node.started != node.waiting || !context["wake_receipt"].is_null() {
        return Ok(Progress::Invalid);
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT statement_timestamp()")
        .fetch_one(&mut *db)
        .await?;
    // Persist the first deadline. Reopening or resuming a suspended run
    // must not postpone it or bind the wait to a later variable value.
    let due = if node.waiting {
        let Ok(due) = serde_json::from_value::<DateTime<Utc>>(native["timer_after"].clone()) else {
            return Ok(Progress::Invalid);
        };
        if context["pending_waits"]
            != json!([{"node_key":node.node_key,"due_at":native["timer_after"]}])
        {
            return Ok(Progress::Invalid);
        }
        due
    } else {
        use super::super::bpmn_linear_compiler::timers::{self, Deadline};
        let due = match timers::due(config, data, now) {
            Some(Deadline::At(at)) => at,
            Some(Deadline::Exhausted) => {
                // A finite cycle can have no remaining occurrence. Keep the
                // wait cancellable without polling or inventing a firing.
                let pending = json!([{"node_key":node.node_key}]);
                wait::arm(db, run, node, native, pending).await?;
                return Ok(Progress::Wait(Next::Release));
            }
            None => return Ok(Progress::Invalid),
        };
        if due > now {
            arm(db, run, node, native, context, now, due).await?;
        }
        due
    };
    if due > now {
        return Ok(Progress::Wait(Next::After(
            (due - now).to_std().unwrap_or_default(),
        )));
    }
    if let Some(fields) = native.as_object_mut() {
        fields.remove("timer_after");
    }
    if let Some(fields) = context.as_object_mut() {
        fields.remove("pending_waits");
        fields.insert("due_at".into(), json!(due));
    }
    Ok(node
        .admission_order
        .checked_add(1)
        .map_or(Progress::Invalid, Progress::Done))
}

pub(super) fn continuation<'a>(graph: &'a Value, node: &str, schedule: &Schedule) -> Option<Transition<'a>> {
    if node == schedule.finish {
        return Some(Transition::Finish { values: Default::default(), names: &[] });
    }
    let next = if node == schedule.start { &schedule.scope } else if node == schedule.scope {
        &schedule.finish
    } else { return None };
    let edge = graph["flows"].as_array()?.iter().find(|f| f["source"] == node && f["target"].as_str() == Some(next.as_str()))?;
    Some(Transition::Follow { flow:edge["id"].as_str()?, target:edge["target"].as_str()?, decision:None })
}

#[test]
fn join_restores_fifo_arrivals_and_consumes_each_once() {
    let scope = Uuid::new_v4();
    let inputs = vec!["fast".to_owned(), "slow".to_owned()];
    let mut cursor = Cursor::default();
    cursor.counts.insert("fast".into(), 2);
    assert!(cursor.group(scope, &inputs, 1).is_none());
    let mut resumed: Cursor = serde_json::from_value(json!(cursor)).unwrap();
    // An earlier snapshot could hold an unconsumed id. Drain it first.
    let old = Uuid::new_v4();
    resumed.queues.insert("fast".into(), VecDeque::from([old]));
    resumed.counts.insert("slow".into(), 1);
    assert_eq!(
        resumed.group(scope, &inputs, 1),
        Some(vec![old, occurrence(scope, "slow", 1)])
    );
    assert!(!resumed.balanced(&inputs));
    resumed.counts.insert("slow".into(), 2);
    assert_eq!(
        resumed.group(scope, &inputs, 2),
        Some(vec![
            occurrence(scope, "fast", 2),
            occurrence(scope, "slow", 2)
        ])
    );
    assert!(resumed.balanced(&inputs));
    assert!(resumed.queues.values().all(VecDeque::is_empty));
}
