//! The scope is the sole waiting occurrence. Each due boundary updates its
//! frontier and any resulting join/split in the same locked run transaction.
use super::*;
use super::super::bpmn_linear_compiler::timer_cycle::Schedule;
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, VecDeque};

#[derive(serde::Deserialize, serde::Serialize, Default)]
struct Cursor {
    next: usize,
    queues: BTreeMap<String, VecDeque<Uuid>>,
}

impl Cursor {
    fn arrive(&mut self, key: &str, id: Uuid, inputs: usize) -> Option<Vec<Uuid>> {
        self.next += 1;
        self.queues.entry(key.to_owned()).or_default().push_back(id);
        if self.queues.len() != inputs || self.queues.values().any(VecDeque::is_empty) {
            return None;
        }
        self.queues.values_mut().map(VecDeque::pop_front).collect()
    }
}

pub(super) enum Progress {
    Wait(Next),
    Done(i64),
    Invalid,
}

async fn complete(
    db: &mut PgConnection,
    run: Uuid,
    key: &str,
    order: &mut i64,
    context: Value,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    *order += 1;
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
    let Some(mut order) = native["frontier_sequence"].as_i64().filter(|n| *n >= node.admission_order && *n < 4096) else {
        return Ok(Progress::Invalid)
    };
    let (anchor, now): (DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "SELECT coalesce(started_at,statement_timestamp()), statement_timestamp()
         FROM public.process_node_runs WHERE id=$1")
        .bind(node.id).fetch_one(&mut *db).await?;
    // Consume at most one arrival per transaction, even if a long outage
    // left the entire schedule overdue. All deadlines use the original anchor.
    if let Some((at,key)) = schedule.arrivals.get(cursor.next)
        && anchor + chrono::Duration::seconds(*at) <= now
    {
        let id = complete(db, run, key, &mut order,
            json!({"body_path":[],"token_predecessors":[node.id],"due_at":anchor + chrono::Duration::seconds(*at)})).await?;
        if let Some(group) = cursor.arrive(key, id, schedule.inputs) {
            let join = complete(db, run, &schedule.gateway, &mut order,
                json!({"body_path":[],"token_predecessors":group})).await?;
            for (flow, end) in &schedule.branches {
                complete(db, run, end, &mut order,
                    json!({"body_path":[],"token_predecessors":[join],"incoming_flow":flow})).await?;
            }
        }
    }
    let due = anchor + chrono::Duration::seconds(schedule.arrivals.get(cursor.next)
        .map_or(schedule.duration, |(at,_)| *at));
    if cursor.next == schedule.arrivals.len() && due <= now {
        if cursor.queues.values().any(|q| !q.is_empty()) { return Ok(Progress::Invalid) }
        complete(db, run, &schedule.timer, &mut order,
            json!({"body_path":[schedule.scope],"token_predecessors":[node.id],"due_at":due})).await?;
        if let Some(map) = context.as_object_mut() {
            map.remove("pending_waits");
            map.remove("timer_cursor");
        }
        if let Some(map) = native.as_object_mut() { map.remove("timer_after"); }
        return Ok(Progress::Done(order + 1));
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
    Ok(Progress::Done(node.admission_order + 1))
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
    let [a,b,c,d] = std::array::from_fn(|_| Uuid::new_v4());
    let mut cursor = Cursor::default();
    assert!(cursor.arrive("fast",a,2).is_none());
    assert!(cursor.arrive("fast",b,2).is_none());
    let mut resumed: Cursor = serde_json::from_value(json!(cursor)).unwrap();
    assert_eq!(resumed.arrive("slow",c,2), Some(vec![a,c]));
    assert_eq!(resumed.arrive("slow",d,2), Some(vec![b,d]));
    assert_eq!(resumed.next,4);
    assert!(resumed.queues.values().all(VecDeque::is_empty));
}
