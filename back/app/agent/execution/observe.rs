//! Merge committed control positions with their preceding durable text batches.
//! A subscriber owns a cursor, never a writer, worker or provider connection.
use super::control::{self, Producer, Run};
use super::*;
use crate::app::harness::contracts::{StreamMode, Usage, UsageQuality};
use futures_util::stream::BoxStream;
use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};
use store::{files, stream};
use tokio::{sync::watch, time::Instant};

const ACCESS_INTERVAL: Duration = Duration::from_secs(1);

type Events<'a> = BoxStream<'a, Result<wire::Event, wire::Error>>;

#[derive(sqlx::FromRow)]
struct State {
    id: Uuid,
    run: Uuid,
    attempt: Uuid,
    revision: i64,
    state: String,
    boundary: i64,
    evidence: Option<Value>,
    result: Option<Value>,
    started: bool,
    calls: Vec<Uuid>,
    expired: bool,
}

fn terminal(state: &str) -> bool {
    matches!(state, "cancelled" | "completed" | "failed")
}

struct Reader<'a> {
    ctx: &'a Context<'a>,
    root: Uuid,
    scope: Uuid,
    request: Uuid,
    runs: Vec<Run>,
    states: VecDeque<State>,
    control: Uuid,
    physical: Uuid,
    producer: Producer,
    run: Uuid,
    revision: i64,
    level: Value,
    mode: Value,
    status: Value,
    live: Option<(watch::Receiver<u64>, watch::Receiver<()>)>,
    billed: Vec<(Uuid, Usage)>,
    totals: Value,
    latest: Option<Value>,
    cursor: String,
    sequence: HashMap<Uuid, u64>,
    after: u64,
    high: u64,
    expired: bool,
    checked: Instant,
    queue: VecDeque<Value>,
}

impl<'a> Reader<'a> {
    async fn new(
        ctx: &'a Context<'a>,
        request: Uuid,
        root: Uuid,
        snapshot: bool,
    ) -> Result<Self, Code> {
        let mut reader = Self {
            ctx,
            root,
            request,
            scope: Uuid::new_v5(
                &root,
                format!("{}:{:?}", ctx.actor.user.id, ctx.actor.role_id).as_bytes(),
            ),
            runs: vec![],
            states: VecDeque::new(),
            control: Uuid::nil(),
            physical: Uuid::nil(),
            producer: Producer::new(Uuid::nil()),
            run: root,
            revision: 0,
            level: Value::Null,
            mode: Value::Null,
            status: Value::Null,
            live: None,
            billed: vec![],
            totals: Value::Null,
            latest: None,
            cursor: String::new(),
            sequence: HashMap::new(),
            after: 0,
            high: 0,
            expired: false,
            checked: Instant::now(),
            queue: VecDeque::new(),
        };
        reader.refresh(snapshot).await?;
        Ok(reader)
    }

    async fn refresh(&mut self, snapshot: bool) -> Result<(), Code> {
        let mut tx = self.ctx.pool.begin().await.map_err(storage)?;
        let runs = control::chain(self.ctx, &mut tx, self.root, false).await?;
        self.verify_lineage(&runs)?;
        let root = &runs[0];
        self.level = root.request["execution"]["level"].clone();
        for run in &runs {
            if run.request["execution"]["level"] != self.level {
                return Err("storage");
            }
            // Work may still be verifying a completed tool call's grants.
            // Hold the final boundary and result until settlement commits.
            let visible =
                run.version() - i64::from(run.view.as_ref().is_some_and(|v| v.pending_publication));
            if self.revision >= visible {
                continue;
            }
            if !self.runs.iter().any(|r| r.id == run.id) {
                store::hydrate_input(run.id, run.request.clone())
                    .await
                    .map_err(error)?;
            }
            let rows=sqlx::query_as::<_,State>(
                "SELECT s.id,s.inference_id AS run,s.attempt_id AS attempt,s.revision::bigint+$2 AS revision,
                        s.state,s.boundary,s.evidence,
                        CASE WHEN s.revision=(a.result->>'control_revision')::int THEN a.result END AS result,
                        a.started_at IS NOT NULL AS started,coalesce(a.result->'stream_expired'='true'::jsonb,false) AS expired,
                        CASE WHEN $4 AND s.revision=(a.result->>'control_revision')::int THEN
                          ARRAY(SELECT c.id FROM llm_calls c WHERE c.inference_attempt_id=a.id ORDER BY c.started_at,c.id)
                          ELSE ARRAY[]::uuid[] END AS calls
                 FROM llm_execution_states s JOIN llm_inference_attempts a ON a.id=s.attempt_id
                 WHERE s.inference_id=$1 AND s.revision::bigint+$2>$3 AND s.revision::bigint+$2<=$5
                 ORDER BY s.revision"
            ).bind(run.id).bind(run.base).bind(self.revision).bind(self.level == "llm_call")
             .bind(visible).fetch_all(&mut *tx).await.map_err(storage)?;
            self.expired |= rows.iter().any(|s| s.expired);
            self.states.extend(rows);
        }
        let current = runs.last().unwrap();
        if snapshot {
            // The gateway bills Claude calls independently. Its first event
            // proves which attempt owns the invoice, including late updates.
            let calls: Vec<Uuid> = sqlx::query_scalar(
                "SELECT c.id FROM llm_calls c
                 JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id
                 WHERE a.inference_id=ANY($1)
                 UNION ALL
                 SELECT c.id FROM llm_inferences i
                 JOIN llm_inference_attempts a ON a.inference_id=i.id
                 JOIN llm_calls c ON c.agent_run_id=(i.request->>'run_id')::uuid
                 JOIN llm_call_events e ON e.call_id=c.id AND e.sequence=1
                 WHERE i.id=ANY($2) AND c.inference_attempt_id IS NULL
                   AND c.llm_id::text=i.request->>'llm_id' AND c.agent_id::text=i.request->>'agent_id'
                   AND c.purpose=i.request->>'purpose'
                   AND c.requester_user_id IS NOT DISTINCT FROM i.requester_user_id
                   AND e.payload#>'{request,gateway_attempt}'=to_jsonb(a.id)
                   AND e.payload#>'{producer,parent,attempt_id}'=to_jsonb(a.id)
                   AND e.payload#>'{producer,parent,call_id}'=to_jsonb(c.agent_run_id)",
            )
            .bind(runs.iter().map(|r| r.id).collect::<Vec<_>>())
            .bind(runs.iter().filter(|r| r.manual && r.request["llm_id"].is_number())
                .map(|r| r.id).collect::<Vec<_>>())
            .fetch_all(&mut *tx).await.map_err(storage)?;
            let (_, usage) = store::usage_for_calls(&mut tx, &calls)
                .await
                .map_err(error)?;
            self.totals = usage_projection(usage);
        } else {
            self.live = Some((
                stream::subscribe(current.id, current.attempt),
                stream::controls(current.id, current.attempt),
            ));
        }
        self.high = if current.status == "running" {
            stream::highwater(current.id, current.attempt)
                .await
                .map_err(error)?
        } else {
            0
        };
        tx.commit().await.map_err(storage)?;
        self.runs = runs;
        self.checked = Instant::now();
        Ok(())
    }

    fn verify_lineage(&self, runs: &[Run]) -> Result<(), Code> {
        if self.runs.len() > runs.len()
            || self
                .runs
                .iter()
                .zip(runs)
                .any(|(before, now)| before.id != now.id)
        {
            return Err("forbidden");
        }
        Ok(())
    }

    async fn reauthorize(&mut self) -> Result<(), Code> {
        if self.checked.elapsed() < ACCESS_INTERVAL {
            return Ok(());
        }
        let mut tx = self.ctx.pool.begin().await.map_err(storage)?;
        let runs = control::chain(self.ctx, &mut tx, self.root, false).await?;
        self.verify_lineage(&runs)?;
        tx.commit().await.map_err(storage)?;
        self.checked = Instant::now();
        Ok(())
    }

    fn emit(&mut self, event: Value) {
        let key = if event["kind"] == "state" {
            self.control.to_string()
        } else {
            format!(
                "{}:{}:{}:{}",
                self.control, event["producer"]["call_id"], event["sequence"], event["kind"]
            )
        };
        self.cursor = Uuid::new_v5(&self.scope, key.as_bytes()).to_string();
        self.queue.push_back(
            json!({"type":"event","version":1,"execution_id":self.root,"request_id":self.request,
            "revision":self.revision,"cursor":self.cursor,"event":event}),
        );
    }

    fn produce(&mut self, call: Uuid, kind: &str, value: Value) {
        let producer = if self.level == "llm_call" {
            json!({"level":"llm_call","call_id":call})
        } else {
            let mut producer =
                json!({"level":self.level,"call_id":self.root,"attempt_id":self.producer.id});
            if self.level == "agent_run" {
                producer["origin"] = self.mode["origin"].clone();
            }
            producer
        };
        let key = if self.level == "llm_call" {
            call
        } else {
            self.producer.id
        };
        let seq = self.sequence.entry(key).or_default();
        *seq += 1;
        let mut body = json!({"producer":producer,"sequence":*seq});
        body[kind] = value;
        if kind == "result" {
            self.latest = Some(body.clone());
        }
        body["kind"] = json!(kind);
        self.emit(body);
    }

    async fn page(&mut self, end: u64) -> Result<(), Code> {
        // A private draft is not part of this producer's public sequence.
        // The authorized answer, if accepted, arrives in the final receipt.
        if self
            .runs
            .iter()
            .find(|r| r.id == self.run)
            .ok_or("storage")?
            .private_draft()
        {
            self.after = end;
            return Ok(());
        }
        let frames = stream::read(self.run, self.physical, self.after)
            .await
            .map_err(error)?;
        if frames.is_empty() {
            return Err("storage");
        }
        for frame in frames {
            if frame.sequence > end {
                break;
            }
            if frame.sequence != self.after + 1 {
                return Err("storage");
            }
            self.after = frame.sequence;
            let message = frame.message;
            self.produce(
                frame.call,
                "message",
                json!({
                    "kind":"text","format":self.mode["format"],"block_id":message.stream_id,
                    "mode":message.stream_mode,"complete":message.stream_complete.unwrap_or(false),
                    "text":message.content
                }),
            );
        }
        Ok(())
    }

    async fn transition(&mut self, row: State) -> Result<(), Code> {
        if self.revision + 1 != row.revision {
            return Err("storage");
        }
        if row.attempt != self.physical {
            self.physical = row.attempt;
            self.producer = Producer::new(row.attempt);
            self.run = row.run;
            self.after = 0;
            self.mode = self
                .runs
                .iter()
                .find(|r| r.id == row.run)
                .ok_or("storage")?
                .request["execution"]
                .clone();
        }
        let concludes = self
            .producer
            .advance(row.id, &row.state, row.started, row.result.is_some());
        self.revision = row.revision;
        self.control = row.id;
        let mut proof = if let Some(reference) = row.evidence {
            files::read_blob(row.run, &reference).await.map_err(error)?
        } else {
            json!({"waits":[],"effects":[],"proposals":[]})
        };
        let state = row.state.as_str();
        let source = self
            .runs
            .iter()
            .find(|r| r.id == row.run)
            .ok_or("storage")?;
        let actions = control::visible_actions(source, state, &self.level);
        let private_draft = source.private_draft();
        let mut status = json!({"state":state,"actions":actions,"waits":proof["waits"]});
        if state == "running" {
            status["attempt_id"] = json!(self.producer.id);
        }
        if state == "stopping" {
            status["stop_confirmation"] = json!("requested");
        }
        if state == "cancelled" {
            status["stop_confirmation"] = json!(if row.started { "unknown" } else { "confirmed" });
        }
        let mut dispatch = self.mode["dispatch"].clone();
        if row.expired
            && self.level == "llm_call"
            && let Some(reference) = &row.result
        {
            // Text expires, but a physical producer's conclusion keeps its
            // original position, including on an attempt with several calls.
            let mut total = 0u64;
            for call in &row.calls {
                let count = reference["stream_counts"][call.to_string()]
                    .as_u64()
                    .or_else(|| (row.calls.len() == 1).then_some(row.boundary as u64))
                    .ok_or("storage")?;
                total = total.checked_add(count).ok_or("storage")?;
                self.sequence.insert(*call, count);
            }
            if total != row.boundary as u64 {
                return Err("storage");
            }
        }
        let final_value = match row.result {
            Some(result) => Some(
                store::hydrate_result(row.run, row.attempt, result)
                    .await
                    .map_err(error)?,
            ),
            None => None,
        };
        let dispatch_step = self.level == "agent_run" && dispatch.is_null();
        if dispatch_step
            && state == "completed"
            && let Some(result) = &final_value
        {
            let frozen = store::hydrate_input(row.run, source.request.clone())
                .await
                .map_err(error)?;
            dispatch =
                crate::app::dispatch::work_model_route(&frozen, &result["structured_output"])
                    .ok_or("protocol")?;
        }
        if self.level == "agent_run"
            && !dispatch.is_null()
            && (state == "running" && !self.sequence.contains_key(&self.producer.id)
                || dispatch_step && state == "completed")
        {
            self.produce(
                self.root,
                "message",
                json!({"kind":"dispatch","decision":dispatch}),
            );
        }
        if concludes {
            if self.level == "llm_call" {
                let mut tx = self.ctx.pool.begin().await.map_err(storage)?;
                for call in &row.calls {
                    let model: Option<i32> =
                        sqlx::query_scalar("SELECT llm_id FROM llm_calls WHERE id=$1")
                            .bind(call)
                            .fetch_one(&mut *tx)
                            .await
                            .map_err(storage)?;
                    let physical = store::physical_result(&mut tx, row.run, *call)
                        .await
                        .map_err(error)?
                        .ok_or("storage")?;
                    let selected = Some(call) == row.calls.last();
                    let payload = if selected {
                        final_value.as_ref().unwrap_or(&physical)
                    } else {
                        &physical
                    };
                    let outcome = if selected && state == "paused" {
                        "interrupted"
                    } else if selected {
                        state
                    } else if physical["success"] == true {
                        "completed"
                    } else {
                        "failed"
                    };
                    let mut result = project(payload, outcome, &self.mode, &proof, Value::Null)?;
                    result["model_id"] = json!(model.ok_or("storage")?);
                    // Billing corrections update snapshot totals only. The
                    // physical event is the producer's immutable receipt.
                    result["usage"] = usage_projection(
                        serde_json::from_value(physical["usage"].clone()).map_err(|_| "storage")?,
                    );
                    self.produce(*call, "result", result);
                }
                tx.commit().await.map_err(storage)?;
            } else {
                let mut payload = final_value.unwrap_or(Value::Null);
                if state == "waiting" && payload.is_null() {
                    payload = json!({"usage":proof["usage"]});
                }
                let usage =
                    serde_json::from_value(payload["usage"].clone()).map_err(|_| "storage")?;
                payload["usage"] = json!(committed_usage(&mut self.billed, self.physical, usage));
                if dispatch_step
                    || dispatch["route"] == "plan"
                    || private_draft && state != "completed"
                {
                    payload["result"] = Value::Null;
                    payload["structured_output"] = Value::Null;
                }
                for value in proof["proposals"].as_array().into_iter().flatten() {
                    self.produce(
                        self.root,
                        "message",
                        json!({"kind":"proposal","proposal":value}),
                    );
                }
                for value in proof["effects"].as_array().into_iter().flatten() {
                    self.produce(
                        self.root,
                        "message",
                        json!({"kind":"effect","effect":value}),
                    );
                }
                if terminal(state) {
                    proof["waits"] = json!([]);
                }
                let result = project(&payload, state, &self.mode, &proof, dispatch)?;
                self.produce(self.root, "result", result);
            }
        }
        self.status = status;
        self.emit(json!({"kind":"state","status":self.status}));
        Ok(())
    }

    async fn next(&mut self) -> Result<Option<Value>, Code> {
        loop {
            if let Some(frame) = self.queue.pop_front() {
                self.reauthorize().await?;
                return Ok(Some(frame));
            }
            if let Some(state) = self.states.front() {
                if state.attempt == self.physical && self.after < state.boundary as u64 {
                    if state.expired
                        && !self
                            .runs
                            .iter()
                            .find(|r| r.id == state.run)
                            .ok_or("storage")?
                            .private_draft()
                    {
                        // Agent dispatch, effect and result events share the
                        // producer sequence with the now absent text frames.
                        let end = state.boundary as u64;
                        if self.level != "llm_call" {
                            *self.sequence.entry(self.producer.id).or_default() += end - self.after;
                        }
                        self.after = end;
                    } else {
                        self.page(state.boundary as u64).await?;
                    }
                } else {
                    let state = self.states.pop_front().unwrap();
                    self.transition(state).await?;
                }
            } else if self.after < self.high {
                self.page(self.high).await?;
            } else {
                return Ok(None);
            }
        }
    }

    async fn catch_up(&mut self, after: Option<&str>) -> Result<(), Code> {
        let Some(after) = after else {
            return if self.expired {
                Err("cursor_expired")
            } else {
                Ok(())
            };
        };
        while let Some(frame) = self.next().await? {
            if frame["cursor"] == after {
                if self.expired && (!self.queue.is_empty() || !self.states.is_empty()) {
                    return Err("cursor_expired");
                }
                return Ok(());
            }
        }
        Err("cursor_expired")
    }
}

/// Each call belongs to exactly one physical attempt. A wait followed by a
/// continuation on the same lease freezes a new cumulative receipt for that
/// attempt. Other attempts keep their own receipts across manual resumes.
fn committed_usage(billed: &mut Vec<(Uuid, Usage)>, attempt: Uuid, usage: Usage) -> Usage {
    if let Some((_, current)) = billed.iter_mut().find(|(id, _)| *id == attempt) {
        *current = usage;
    } else {
        billed.push((attempt, usage));
    }
    let mut total = Usage::default();
    for (_, item) in billed.iter().filter(|(_, item)| item.requests != 0) {
        if total.requests == 0 {
            total = *item;
            continue;
        }
        total.requests += item.requests;
        total.input_tokens += item.input_tokens;
        total.output_tokens += item.output_tokens;
        total.cache_read_tokens += item.cache_read_tokens;
        total.cache_write_tokens += item.cache_write_tokens;
        total.reasoning_tokens += item.reasoning_tokens;
        total.cost += item.cost;
        total.token_quality = lower_quality(total.token_quality, item.token_quality);
        total.cost_quality = lower_quality(total.cost_quality, item.cost_quality);
    }
    // The effect journal already carries the logical run's cumulative count.
    total.tool_calls = usage.tool_calls;
    total
}

fn lower_quality(a: UsageQuality, b: UsageQuality) -> UsageQuality {
    use UsageQuality::*;
    match (a, b) {
        (Unknown, _) | (_, Unknown) => Unknown,
        (Partial, _) | (_, Partial) => Partial,
        (Estimated, _) | (_, Estimated) => Estimated,
        (Exact, Exact) => Exact,
    }
}

fn usage_projection(usage: Usage) -> Value {
    let mut value = json!({"model_calls":usage.requests,"tool_calls":usage.tool_calls,
        "token_quality":usage.token_quality,"cost_quality":usage.cost_quality});
    if value["token_quality"] != "unknown" {
        for name in [
            "input_tokens",
            "output_tokens",
            "reasoning_tokens",
            "cache_read_tokens",
            "cache_write_tokens",
        ] {
            value[name] = json!(usage)[name].clone();
        }
    }
    if value["cost_quality"] != "unknown" {
        value["cost_usd"] = json!(usage.cost.to_string());
    }
    value
}

fn project(
    payload: &Value,
    state: &str,
    mode: &Value,
    proof: &Value,
    dispatch: Value,
) -> Result<Value, Code> {
    let mut result = json!({"outcome":state,"completeness":"none",
        "usage":usage_projection(serde_json::from_value(payload["usage"].clone()).map_err(|_|"storage")?),
        "duration_ms":(payload["execution_time"].as_f64().unwrap_or_default()*1000.).round() as u64,
        "effects":proof["effects"],"proposals":proof["proposals"],"waits":proof["waits"]});
    if !dispatch.is_null() {
        result["dispatch"] = dispatch;
    }
    if let Some(text) = payload["result"].as_str().filter(|s| !s.is_empty()) {
        result["parts"] = json!([{"kind":"text","format":mode["format"],"text":text}]);
    }
    if !payload["structured_output"].is_null() {
        result["structured_output"] = payload["structured_output"].clone();
    }
    if result.get("parts").is_some() || result.get("structured_output").is_some() {
        result["completeness"] = json!(if state == "completed" {
            "complete"
        } else {
            "partial"
        });
    }
    if state == "failed" {
        let code = payload["metadata"]["error_code"]
            .as_str()
            .or(payload["metadata"]["problem_code"].as_str())
            .unwrap_or("provider");
        result["problem"] = problem(code);
    }
    Ok(result)
}

pub(crate) async fn get(
    ctx: &Context<'_>,
    request: wire::Get,
) -> Result<wire::Snapshot, wire::Error> {
    snapshot(ctx, &request)
        .await
        .map_err(|code| failure(request.request_id(), code))
}

async fn snapshot(ctx: &Context<'_>, request: &wire::Get) -> Result<wire::Snapshot, Code> {
    let root = id(&request["execution_id"])?;
    let mut reader = Reader::new(ctx, request.request_id(), root, true).await?;
    let mut blocks: Vec<Value> = Vec::new();
    let mut attempt = Uuid::nil();
    while let Some(frame) = reader.next().await? {
        if reader.producer.id != attempt {
            blocks.clear();
            attempt = reader.producer.id;
        }
        let event = &frame["event"];
        let message = &event["message"];
        if message["kind"] == "text" {
            let block = if let Some(index) = blocks.iter().position(|b| {
                b["producer"] == event["producer"] && b["block_id"] == message["block_id"]
            }) {
                &mut blocks[index]
            } else {
                blocks.push(json!({"producer":event["producer"],"block_id":message["block_id"],"format":message["format"],"text":"","complete":false}));
                blocks.last_mut().unwrap()
            };
            if block["complete"] == true || block["format"] != message["format"] {
                return Err("protocol");
            }
            let Value::String(text) = &mut block["text"] else {
                return Err("protocol");
            };
            if message["mode"] == json!(StreamMode::Snapshot) {
                text.clear();
            }
            text.push_str(message["text"].as_str().ok_or("protocol")?);
            block["complete"] = message["complete"].clone();
        }
    }
    let mut snapshot = json!({"type":"snapshot","request_id":request.request_id(),"version":1,"execution_id":root,
        "revision":reader.revision,"cursor":reader.cursor,"status":reader.status,"level":reader.level,"blocks":blocks,"usage":reader.totals});
    if let Some(latest) = reader.latest {
        if reader
            .runs
            .last()
            .is_some_and(|run| run.manual && run.request["llm_id"].is_null())
        {
            // An independent endpoint selects and accounts for its own model.
            snapshot["usage"] = latest["result"]["usage"].clone();
        } else {
            snapshot["usage"]["tool_calls"] = latest["result"]["usage"]["tool_calls"].clone();
        }
        snapshot["latest"] = latest;
    }
    wire::Snapshot::try_from(snapshot).map_err(|_| "protocol")
}

pub(crate) async fn observe<'a>(
    ctx: &'a Context<'a>,
    request: wire::Observe,
) -> Result<Events<'a>, wire::Error> {
    let key = request.request_id();
    let reject = |code| failure(key, code);
    let root = id(&request["execution_id"]).map_err(reject)?;
    let mut reader = Reader::new(ctx, key, root, false).await.map_err(reject)?;
    reader
        .catch_up(request["after"].as_str())
        .await
        .map_err(reject)?;
    Ok(Box::pin(async_stream::try_stream! {
        let (mut live,mut controls)=reader.live.take().ok_or_else(||failure(key,"storage"))?;
        loop {
            if let Some(event)=reader.next().await.map_err(|code|failure(key,code))?{
                yield wire::Event::try_from(event).map_err(|_|failure(key,"protocol"))?;
                continue;
            }
            if terminal(reader.status["state"].as_str().unwrap_or("")){break;}
            let deadline=reader.checked+ACCESS_INTERVAL;
            tokio::select!{
                biased;
                _=tokio::time::sleep_until(deadline)=>{}
                update=controls.changed()=>{
                    if update.is_err(){tokio::time::sleep_until(deadline).await;}
                }
                update=live.changed()=>{
                    let boundary=*live.borrow_and_update();
                    if update.is_ok() && reader.status["state"]=="running" && matches!(controls.has_changed(),Ok(false)){
                        reader.high=reader.high.max(boundary);
                        continue;
                    }else if update.is_err(){
                        tokio::time::sleep_until(deadline).await;
                    }
                }
            }
            reader.refresh(false).await.map_err(|code|failure(key,code))?;
            (live,controls)=reader.live.take().ok_or_else(||failure(key,"storage"))?;
        }
    }))
}
