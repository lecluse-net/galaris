use super::*;
use futures_util::TryStreamExt;
use store::{approvals, profile_controls};

/// One physical attempt can issue several results across checkpoints.
/// Only the first running position after a conclusion starts a new producer.
pub(super) struct Producer {
    pub(super) id: Uuid,
    concluded: bool,
    held: bool,
}

impl Producer {
    pub(super) fn new(attempt: Uuid) -> Self {
        Self {
            id: attempt,
            concluded: false,
            held: false,
        }
    }

    pub(super) fn advance(
        &mut self,
        position: Uuid,
        state: &str,
        started: bool,
        has_result: bool,
    ) -> bool {
        if self.concluded && state == "running" {
            self.id = position;
            self.concluded = false;
        }
        let waiting = state == "waiting" && !self.held;
        self.held = matches!(state, "waiting" | "paused");
        let concludes = started && !self.concluded && (has_result || waiting);
        self.concluded |= concludes;
        concludes
    }
}

pub(super) struct Run {
    pub id: Uuid,
    pub attempt: Uuid,
    pub base: i64,
    pub revision: i32,
    pub domain: String,
    pub request: Value,
    pub status: String,
    pub manual: bool,
    pub view: Option<profile_controls::View>,
}

impl Run {
    pub fn version(&self) -> i64 {
        self.base + i64::from(self.revision)
    }

    pub fn private_draft(&self) -> bool {
        self.view.as_ref().is_some_and(|view| view.suppress_stream)
    }
}

/// Follow only an explicit domain-owned transfer. An unrelated later round
/// or a manual retry may not inherit the original execution's permissions.
pub(super) async fn chain(
    ctx: &Context<'_>,
    tx: &mut Tx<'_>,
    root: Uuid,
    write: bool,
) -> Result<Vec<Run>, Code> {
    // Work holds its own row while rechecking the manager. Keep both
    // identity checks compatible before locking the execution's owner.
    ctx.actor
        .lock_shared_identity(tx, &HeaderMap::new())
        .await
        .map_err(|_| "forbidden")?;
    let mut run = root;
    let mut base = 0;
    let mut runs = Vec::new();
    loop {
        let (domain, owner): (String, Option<i32>) = sqlx::query_as(
            "SELECT coalesce(authority->>'source_kind','direct'),requester_user_id
             FROM llm_inferences WHERE id=$1 AND request ? 'run_file'
               AND coalesce(request#>>'{execution,origin}','') NOT IN ('api','internal')",
        )
        .bind(run)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or("not_found")?;
        if domain == "direct" {
            if owner != Some(ctx.actor.user.id) {
                return Err("not_found");
            }
            // The identity is already pinned. Do not upgrade the shared lock
            // when two readers of the same direct execution arrive together.
            if !crate::core::authorize::lock_any(
                tx,
                ctx.actor.user.id,
                ctx.actor.role_id,
                DIRECT_PRIVILEGES,
            )
            .await
            .map_err(|_| "forbidden")?
            {
                return Err("forbidden");
            }
        } else if !profile_controls::access(tx, ctx.actor, run).await? {
            return Err("forbidden");
        }
        // A command may have committed while access was checked. Read the
        // matching state in a fresh statement after acquiring the owner lock.
        let lock = if write { "FOR UPDATE" } else { "FOR SHARE" };
        sqlx::query(&format!("SELECT id FROM llm_inferences WHERE id=$1 {lock}"))
            .bind(run)
            .fetch_one(&mut **tx)
            .await
            .map_err(storage)?;
        let (attempt, revision, request, status, manual): (Uuid, i32, Value, String, bool) =
            sqlx::query_as(
                "SELECT a.id,i.revision,i.request,s.state,
                    coalesce(i.authority->'manual_driver'='true'::jsonb,false)
               FROM llm_inferences i
               JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
               JOIN llm_execution_states s ON s.inference_id=i.id AND s.revision=i.revision
              WHERE i.id=$1",
            )
            .bind(run)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?
            .ok_or("storage")?;
        let successor = if domain == "direct" {
            None
        } else if let Some(next) = approvals::successor(tx, run).await.map_err(error)? {
            Some(next)
        } else {
            profile_controls::successor(tx, run).await.map_err(error)?
        };
        let view = if domain == "direct" || write {
            None
        } else {
            let current =
                successor.is_none() && !actions(&status, &request["execution"]["level"]).is_empty();
            Some(profile_controls::view(tx, ctx.actor, run, &domain, current).await?)
        };
        runs.push(Run {
            id: run,
            attempt,
            base,
            revision,
            domain,
            request,
            status,
            manual,
            view,
        });
        let Some(next) = successor else { break };
        if runs.len() >= 256 || runs.iter().any(|r| r.id == next) {
            return Err("storage");
        }
        base += i64::from(revision);
        run = next;
    }
    Ok(runs)
}

pub(crate) async fn command(
    ctx: &Context<'_>,
    request: wire::Command,
) -> Result<wire::Receipt, wire::Error> {
    change(ctx, &request, request.request_id()).await
}

pub(crate) async fn respond(
    ctx: &Context<'_>,
    request: wire::Respond,
) -> Result<wire::Receipt, wire::Error> {
    change(ctx, &request, request.request_id()).await
}

async fn change(
    ctx: &Context<'_>,
    request: &Value,
    key: Uuid,
) -> Result<wire::Receipt, wire::Error> {
    let mut tx = ctx
        .pool
        .begin()
        .await
        .map_err(|_| failure(key, "storage"))?;
    let root = id(&request["execution_id"]).map_err(|code| failure(key, code))?;
    let runs = chain(ctx, &mut tx, root, true)
        .await
        .map_err(|code| failure(key, code))?;
    let run = runs.last().expect("authenticated root");
    let receipt = apply(ctx, &mut tx, request, key, root, run)
        .await
        .map_err(|code| {
            if code == "stale_revision" {
                wire::Error::failure(key, code, Some((root, run.version())))
            } else {
                failure(key, code)
            }
        })?;
    tx.commit().await.map_err(|_| failure(key, "storage"))?;
    if (request["action"] == "stop" || request["action"] == "pause" && run.status != "waiting")
        && receipt["revision"]
            .as_i64()
            .is_some_and(|v| v > run.version())
    {
        store::stream::fence(run.id, run.attempt);
    }
    Ok(receipt)
}

async fn current_producer(tx: &mut Tx<'_>, run: &Run) -> Result<Uuid, Code> {
    // The run is locked. Replay just its current attempt's control positions,
    // without loading the stream, evidence or result files.
    let mut controls = sqlx::query_as::<_, (Uuid, String, bool, bool)>(
        "SELECT s.id,s.state,a.started_at IS NOT NULL,
                coalesce(s.revision=(a.result->>'control_revision')::int,false)
           FROM llm_execution_states s JOIN llm_inference_attempts a ON a.id=s.attempt_id
          WHERE s.inference_id=$1 AND s.attempt_id=$2 AND s.revision<=$3
          ORDER BY s.revision",
    )
    .bind(run.id)
    .bind(run.attempt)
    .bind(run.revision)
    .fetch(&mut **tx);
    let mut producer = Producer::new(run.attempt);
    while let Some((id, state, started, has_result)) = controls.try_next().await.map_err(storage)? {
        producer.advance(id, &state, started, has_result);
    }
    Ok(producer.id)
}

async fn apply(
    ctx: &Context<'_>,
    tx: &mut Tx<'_>,
    request: &Value,
    key: Uuid,
    root: Uuid,
    run: &Run,
) -> Result<wire::Receipt, Code> {
    if run.domain != "direct"
        && request["type"] == "command"
        && !profile_controls::access_command(tx, ctx.actor, run.id).await?
    {
        return Err("forbidden");
    }
    if run.domain != "direct"
        && request["type"] == "respond"
        && request["answer"]["kind"] == "approval"
    {
        approvals::authorize_respond(tx, ctx.actor).await?;
    }
    let intent = Intent::new(ctx.actor.user.id, &run.domain, key, request);
    if let Some(previous) = intent.lookup(tx).await? {
        return wire::Receipt::try_from(previous);
    }
    if request["expected_revision"] != run.version() {
        return Err("stale_revision");
    }
    if let Some(attempt) = request.get("attempt_id") {
        let current = current_producer(tx, run).await?;
        if attempt != &json!(current) {
            return Err("stale_revision");
        }
    }
    let store = InferenceStore::new(ctx.pool.clone());
    let action = request["action"].as_str().unwrap_or("respond");
    let mut successor = None;
    let status = run.status.as_str();
    let unchanged = matches!(
        (status, action),
        ("paused" | "pausing", "pause") | ("stopping" | "cancelled", "stop")
    );
    if action == "respond" {
        if run.domain == "direct" || !matches!(status, "waiting" | "paused") {
            return Err("wait_closed");
        }
        let proof = approvals::evidence(tx, run.id, run.attempt)
            .await
            .map_err(error)?;
        let wait = proof
            .waits
            .iter()
            .find(|row| row["wait_id"] == request["wait_id"])
            .ok_or("wait_closed")?;
        wire::validate_answer(wait, &request["answer"])?;
        approvals::respond(
            tx,
            &store,
            ctx.key,
            ctx.actor,
            run.id,
            id(&request["wait_id"])?,
            &request["answer"],
        )
        .await?;
    } else if !unchanged {
        if !actions(status, &run.request["execution"]["level"]).contains(&action) {
            return Err("conflict");
        }
        if run.domain == "direct" {
            if matches!(action, "resume" | "start" | "replay") {
                recheck_grant(tx, ctx.actor.user.id, &run.request)
                    .await
                    .map_err(|e| e.code())?;
            }
            let receipt = store
                .command_in(
                    tx,
                    run.id,
                    serde_json::from_value(request["action"].clone())
                        .map_err(|_| "invalid_request")?,
                    intent.key,
                    Some(run.revision),
                    Some((ctx.actor.user.id, ctx.actor.role_id)),
                )
                .await
                .map_err(error)?;
            successor = receipt.replay_id;
        } else {
            profile_controls::command(tx, &store, ctx.key, ctx.actor, run.id, action).await?;
        }
    }
    if !unchanged && run.domain != "direct" {
        sqlx::query("UPDATE llm_inferences SET revision=revision+1 WHERE id=$1 AND revision=$2")
            .bind(run.id)
            .bind(run.revision)
            .execute(&mut **tx)
            .await
            .map_err(storage)?;
        store::record_control(tx, run.id).await.map_err(error)?;
    }
    let revision: i32 = sqlx::query_scalar("SELECT revision FROM llm_inferences WHERE id=$1")
        .bind(run.id)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;
    let mut response = json!({"version":1,"type":"receipt","request_id":key,"action":action,
        "execution_id":root,"revision":run.base+i64::from(revision),
        "status":if unchanged {"unchanged"} else {"accepted"}});
    if let Some(next) = successor {
        response["successor_id"] = json!(next);
    }
    let receipt = wire::Receipt::try_from(response)?;
    intent.record(tx, root, &receipt).await?;
    Ok(receipt)
}

pub(super) fn actions(state: &str, level: &Value) -> &'static [&'static str] {
    match state {
        "prepared" => &["start", "stop"],
        "queued" | "running" | "waiting" => &["pause", "stop"],
        "paused" | "interrupted" => &["resume", "stop"],
        "pausing" => &["stop"],
        "completed" | "failed" | "cancelled" if level == "llm_call" => &["replay"],
        _ => &[],
    }
}

pub(super) fn visible_actions(run: &Run, state: &str, level: &Value) -> Vec<&'static str> {
    actions(state, level)
        .iter()
        .copied()
        .filter(|action| {
            run.view.as_ref().is_none_or(|view| match *action {
                "stop" => view.stop,
                "pause" | "resume" => view.hold,
                _ => false,
            })
        })
        .collect()
}
