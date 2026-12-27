//! An external action is admitted once, before committing the provider permit.
//! The network request never holds the service, user or target locks.
use super::*;
use crate::app::{
    harness::checkpoint::effects::EffectCall,
    mcp::native::Binding as ToolBinding,
    work::{
        execution::waiting_tool,
        inference::{authorize_work, tool_effects},
    },
};

struct WorkEffect {
    source: generation::WorkSource,
    lease: Uuid,
    call: EffectCall,
    binding: ToolBinding,
}

async fn live_tool(
    db: &mut Tx<'_>,
    key: &Encryption,
    proposal: &DirectoryApprovalProposal,
    id: Uuid,
) -> Result<Option<WorkEffect>, InferenceError> {
    let ApprovalContext::Work {
        work_id,
        run_id,
        requester_user_id,
        ..
    } = proposal.context
    else {
        return Ok(None);
    };
    let held = waiting_tool(db, key, work_id, id, true)
        .await?
        .ok_or(DENY)?;
    let active = authorize_work(db, &held.claim).await?;
    if active.lease_token != held.lease_token
        || active.leaf.is_some()
        || active.requester_user_id != Some(requester_user_id)
        || held.claim.run_id != run_id
        || held.claim.agent_id != proposal.agent_id
        || held.call.operation_id != proposal.operation_id
        || held.call.tool_name != proposal.read().name()
    {
        return Err(DENY);
    }
    Ok(Some(WorkEffect {
        source: generation::WorkSource {
            work_id,
            run_id,
            attempt_id: held.claim.attempt_id,
        },
        lease: held.lease_token,
        call: held.call,
        binding: held.binding,
    }))
}

use crate::app::{
    agent::avatar::generation as avatars,
    image::generation::{self, Dispatch, Prepared},
    services::native_capabilities::Reference,
};
use sqlx::{Acquire, PgPool};
use tokio_util::sync::CancellationToken;

pub(crate) const ACTION: Action = Action::Change(Reference::AvatarGenerate);
const DENY: InferenceError = InferenceError::Forbidden;

fn rejected(error: generation::Error) -> InferenceError {
    match error {
        generation::Error::Storage => InferenceError::Storage,
        _ => DENY,
    }
}

/// Discovery checks the same effective profile and driver as dispatch,
/// without granting access to the model or reserving provider capacity.
pub(crate) async fn check_available(
    db: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
) -> Result<(), InferenceError> {
    let code = crate::app::llm::model_admission::specialist::avatar::catalogue_provider(
        db, key, agent,
    )
    .await
    .map_err(|error| rejected(error.into()))?;
    crate::app::image::native::Driver::for_provider(&code).ok_or(DENY)?;
    Ok(())
}

pub(super) async fn binding(
    db: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
) -> Result<Value, InferenceError> {
    generation::delegated_binding(db, key, agent)
        .await
        .map_err(rejected)
}

use crate::app::process::mcp::change::discovery::Discovery;
use crate::app::services::external_mcp::diagnostic::Prepared as Diagnostic;
use crate::app::services::native_capabilities::ProcessChange;
use crate::app::services::native_capabilities::ServiceChange;
enum Probe {
    Diagnostic(Diagnostic),
    Catalogue(Discovery),
    Refresh(Vec<i32>),
}
#[cfg(target_os="linux")]
mod pdf;
use crate::app::lab::mcp::change::generation as lab_generation;
#[cfg(target_os = "linux")]
mod audio_message;
enum Preparation {
    Connected(Box<crate::app::services::external_mcp::deep::Plan>),
    #[cfg(target_os = "linux")]
    AudioMessage,
    LabDataset(lab_generation::Job),
    ServiceSkill,
    Console(Box<crate::app::console::CommandPlan>),
    Browser(Box<crate::app::browser::session::Plan>),
    Search(search::Plan),
    #[cfg(target_os="linux")]
    PdfPage,
    Mail(Box<crate::bridge::mail::agent::Plan>),
    File(Box<crate::app::file_share::tools::Change>),
    SkillFiles,
    Portrait(Prepared),
    Probe(Probe),
}
pub(crate) struct Job {
    prepared: Preparation,
    claim: Claim,
}
struct Claim {
    id: Uuid,
    target: Option<i32>,
    proposal: DirectoryApprovalProposal,
    original: Snapshot,
    effect: Option<WorkEffect>,
}

async fn decision(db: &mut Tx<'_>, owner: i32) -> Result<(), InferenceError> {
    if !authorize::lock_any(db, owner, None, &["PERMISSION_DECIDE"])
        .await
        .map_err(storage)?
    {
        return Err(DENY);
    }
    Ok(())
}

pub(crate) async fn start(
    db: &mut Tx<'_>,
    key: &Encryption,
    proposal: DirectoryApprovalProposal,
    id: Uuid,
) -> Result<Job, InferenceError> {
    if !proposal.dispatch() {
        return Err(DENY);
    }
    let target = match &proposal.arguments {
        DirectoryApprovalInput::CreateFile(_) => None,
        DirectoryApprovalInput::AgentAdmin(change) => Some(change.target.ok_or(DENY)?),
        DirectoryApprovalInput::Connected(..) | DirectoryApprovalInput::Console(..) | DirectoryApprovalInput::Browser(..) | DirectoryApprovalInput::SearchWeb(_) | DirectoryApprovalInput::Service(_) | DirectoryApprovalInput::Mail(_) => None,
        _ => return Err(DENY),
    };
    let effect = live_tool(db, key, &proposal, id).await?;
    let mut original = snapshot(db, key, &proposal).await?;
    let row = locked_row(db, &proposal, &original, Some(id))
        .await?
        .ok_or(DENY)?;
    if row.request(key, &proposal, &original)?.status != ApprovalStatus::Approved {
        return Err(DENY);
    }
    decision(db, original.owner.user_id).await?;
    let mut tx = db.begin().await.map_err(storage)?;
    let claimed=sqlx::query("UPDATE public.service_action_authorizations SET status='executing',claimed_at=clock_timestamp(),notification_due_at=NULL
        WHERE id=$1 AND status='approved' AND claimed_at IS NULL
          AND (decision_source='human' OR (decision_source='policy' AND mode='enabled' AND policy_source='connection'))
          AND (expires_at IS NULL OR expires_at>clock_timestamp())")
        .bind(id).execute(&mut *tx).await.map_err(storage)?;
    if claimed.rows_affected() != 1 {
        return Err(DENY);
    }
    let prepared = match &proposal.arguments {
        _ if proposal.file_change().is_some() => {
            let (op, args) = proposal.file_change().ok_or(DENY)?;
            let (_, requester) = proposal.context.file_origin()?;
            let mut plan = Box::pin(crate::app::file_share::tools::Change::prepare(
                &mut tx,proposal.agent_id,requester,op,args,key,
            )).await?;
            if proposal.overwrite_copy() {
                let ciphertext = row.encrypted_arguments.as_deref().ok_or(DENY)?;
                let (_, observed) = open_arguments(key, &proposal, id, ciphertext)?;
                plan.bind_copy(observed.ok_or(DENY)?)?;
            }
            Preparation::File(Box::new(plan))
        }
        DirectoryApprovalInput::CreateFile(_) if proposal.service_skill().is_some() => {
            effect.as_ref().ok_or(DENY)?;
            Preparation::ServiceSkill
        }
        DirectoryApprovalInput::Connected(op, args, stamp) => {
            let plan = Box::pin(crate::app::services::external_mcp::deep::Plan::prepare(
                &mut tx, key, proposal.agent_id, *op, args,
            )).await?;
            if !plan.ask || plan.stamp != *stamp || plan.scope != proposal.scope { return Err(DENY); }
            Preparation::Connected(Box::new(plan))
        }
        DirectoryApprovalInput::Console(op, args, _) => {
            let scope = match proposal.context {
                ApprovalContext::Deep(deep) => deep.submission_id,
                _ => effect.as_ref().ok_or(DENY)?.source.work_id,
            };
            let request = crate::app::console::CommandRequest::parse(*op, args)?;
            let plan = Box::pin(crate::app::console::CommandPlan::prepare(
                &mut tx, key, proposal.agent_id, proposal.scope.connection_id,
                scope, proposal.operation_id, request,
            )).await?;
            Preparation::Console(Box::new(plan))
        }
        DirectoryApprovalInput::Browser(..) => {
            effect.as_ref().ok_or(DENY)?;
            Preparation::Browser(original.browser_plan.take().ok_or(DENY)?)
        }
        DirectoryApprovalInput::SearchWeb(_) => {
            // Dispatch exactly the plan covered by the approved fingerprint.
            if !matches!(proposal.context, ApprovalContext::Deep(_)) {
                effect.as_ref().ok_or(DENY)?;
            }
            Preparation::Search(*original.search_plan.take().ok_or(DENY)?)
        }
        DirectoryApprovalInput::Mail(mail) => Preparation::Mail(Box::new(
            Box::pin(mail.edit(&mut tx, key, proposal.agent_id)).await?,
        )),
        DirectoryApprovalInput::AgentAdmin(change) => {
            let prompt = avatars::delegated_prompt(
                &mut tx,
                target.ok_or(DENY)?,
                change.arguments["instructions"]
                    .as_str()
                    .unwrap_or_default(),
            )
            .await
            .map_err(storage)?
            .ok_or(DENY)?;
            Preparation::Portrait(
                generation::prepare_delegated_in(
                    &mut tx,
                    key,
                    proposal.agent_id,
                    prompt,
                    effect.as_ref().map(|e| e.source),
                )
                .await
                .map_err(rejected)?,
            )
        }
        #[cfg(target_os="linux")]
        DirectoryApprovalInput::Service(change) if change.op==ServiceChange::GenerateImage=>{
            let source=effect.as_ref().map(|e|e.source);
            if source.map(|s|s.work_id)!=change.work{return Err(DENY)}
            Preparation::Portrait(Box::pin(generation::delegated::prepare(&mut tx,key,proposal.agent_id,&change.args,source)).await?)
        }
        #[cfg(target_os="linux")]
        DirectoryApprovalInput::Service(change) if change.op==ServiceChange::PdfPage=>Preparation::PdfPage,
        DirectoryApprovalInput::Service(change) if matches!(change.op,ServiceChange::Skill(op) if op.files()) => {
            Preparation::SkillFiles
        }
        DirectoryApprovalInput::Service(change)
            if change.op == ServiceChange::Process(ProcessChange::Sync) =>
        {
            Preparation::Probe(Probe::Catalogue(
                Discovery::prepare(&mut tx, key, &change.args).await?,
            ))
        }
        #[cfg(target_os = "linux")]
        DirectoryApprovalInput::Service(change) if change.op == ServiceChange::AudioMessage => {
            effect.as_ref().ok_or(DENY)?;
            Preparation::AudioMessage
        }
        DirectoryApprovalInput::Service(change) if change.op == ServiceChange::Lab(
            crate::app::services::native_capabilities::LabChange::GenerateDataset
        ) => Preparation::LabDataset(Box::pin(lab_generation::reserve(
            &mut tx, proposal.agent_id, original.owner.user_id, change.work, &change.args, id,
        )).await?),
        DirectoryApprovalInput::Service(change) if change.op == ServiceChange::RefreshCatalogue => {
            let state = change.snapshot(&mut tx, proposal.agent_id, proposal.scope, key).await?;
            let ids = serde_json::from_value(state["reference_before"]["agents"].clone())
                .map_err(|_| DENY)?;
            Preparation::Probe(Probe::Refresh(ids))
        }
        DirectoryApprovalInput::Service(change) => Preparation::Probe(Probe::Diagnostic(
            Diagnostic::resolve(&mut tx, key, proposal.agent_id, change.op, &change.args).await?,
        )),
        _ => return Err(DENY),
    };
    tx.commit().await.map_err(storage)?;
    Ok(Job {
        prepared,
        claim: Claim {
            id,
            target,
            proposal,
            original,
            effect,
        },
    })
}

impl Claim {
    async fn file(
        &self, pool: &PgPool, key: &Encryption, shutdown: CancellationToken,
        plan: crate::app::file_share::tools::Change, started: &mut bool,
    ) -> Result<Value, InferenceError> {
        let ready = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Err(InferenceError::Cancelled),
            result = Box::pin(plan.stage()) => result?,
        };
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        tx.commit().await.map_err(storage)?;
        if shutdown.is_cancelled() {return Err(InferenceError::Cancelled)}
        // The committed claim is single-use, even if the response is lost.
        let result = ready.execute(started).await?;
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        ready.record(&mut tx, &result).await?;
        let after = match &self.proposal.arguments {
            DirectoryApprovalInput::Service(change) =>
                change.snapshot(&mut tx,self.proposal.agent_id,self.proposal.scope,key).await?,
            DirectoryApprovalInput::CreateFile(_) => {
                if let Some(effect) = &self.effect {
                    tool_effects::record_file(&mut tx, effect.source.work_id, self.proposal.operation_id,
                        result["uri"].as_str().ok_or(DENY)?,result["name"].as_str().ok_or(DENY)?,
                        "file_create",1).await?;
                }
                Value::Null
            }
            _ => return Err(DENY),
        };
        self.record(tx, key, result, after).await
    }

    async fn service_skill(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
    ) -> Result<Value, InferenceError> {
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        let work = self.effect.as_ref().ok_or(DENY)?.source.work_id;
        let (path, args) = self.proposal.service_skill().ok_or(DENY)?;
        if shutdown.is_cancelled() {
            return Err(DENY);
        }
        let (value, pending) = service_skill::stage(
            &mut tx,
            self.proposal.agent_id,
            work,
            self.proposal.operation_id,
            path,
            args,
        ).await?.ok_or(DENY)?;
        // A dropped guard restores the filesystem if the claim expired or
        // the transaction cannot atomically record the Work and its receipt.
        if shutdown.is_cancelled() {
            return Err(DENY);
        }
        self.record_in(&mut tx, key, &value, &json!({"path":path})).await?;
        pending.commit(tx, pool).await?;
        Ok(value)
    }

    async fn connected(
        &self, pool: &PgPool, key: &Encryption, shutdown: CancellationToken,
        plan: Box<crate::app::services::external_mcp::deep::Plan>, started: &mut bool,
    ) -> Result<Value, InferenceError> {
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        tx.commit().await.map_err(storage)?;
        let proof = json!(plan.stamp);
        let value = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Err(DENY),
            result = Box::pin(plan.execute(pool,key,started,async |db| self.recheck(db,key).await)) => result?,
        };
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx,key).await?;
        self.record(tx, key, value, proof).await
    }

    async fn console(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
        plan: Box<crate::app::console::CommandPlan>,
        dispatched: &mut bool,
    ) -> Result<Value, InferenceError> {
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        tx.commit().await.map_err(storage)?;
        if shutdown.is_cancelled() { return Err(InferenceError::Cancelled); }
        *dispatched = true;
        let value = plan.execute(&shutdown).await?;
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        let DirectoryApprovalInput::Console(_, _, scope) = &self.proposal.arguments else {
            return Err(DENY);
        };
        self.record(tx, key, value, json!(scope)).await
    }

    async fn browser(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
        plan: Box<crate::app::browser::session::Plan>,
    ) -> Result<Value, InferenceError> {
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        tx.commit().await.map_err(storage)?;
        let result = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Err(DENY),
            result = plan.execute(pool) => result?,
        };
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        let value = plan.publish(&mut tx, self.proposal.operation_id, result).await?;
        self.record(tx, key, value, plan.signature()).await
    }

    async fn search(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
        plan: search::Plan,
    ) -> Result<Value, InferenceError> {
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        tx.commit().await.map_err(storage)?;
        // The committed claim is single-use even if cancellation races transport.
        let value = tokio::select! {
            biased;
            _ = shutdown.cancelled() => return Err(DENY),
            value = plan.execute() => value,
        };
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        self.record(tx, key, value, plan.snapshot()).await
    }

    async fn recheck(&self, db: &mut Tx<'_>, key: &Encryption) -> Result<(), InferenceError> {
        if let ApprovalContext::Deep(deep) = self.proposal.context {
            let pending = Box::pin(crate::app::conversation::deep_tools::native::recover(
                db,
                key,
                deep.session_id,
                deep.submission_id,
                self.id,
            ))
            .await?;
            if pending.operation_id != self.proposal.operation_id
                || pending.agent_id != self.proposal.agent_id
                || pending.scope != self.proposal.scope
                || pending.read() != self.proposal.read()
            {
                return Err(DENY);
            }
        }
        if let Some(old) = &self.effect {
            let current = live_tool(db, key, &self.proposal, self.id)
                .await?
                .ok_or(DENY)?;
            if old.source.attempt_id != current.source.attempt_id
                || old.lease != current.lease
                || old.call != current.call
                || old.binding != current.binding
            {
                return Err(DENY);
            }
        }
        let now = snapshot(db, key, &self.proposal).await?;
        let row = locked_row(db, &self.proposal, &now, Some(self.id))
            .await?
            .ok_or(DENY)?;
        if now.missing_reference
            || now.remember_fingerprint != self.original.remember_fingerprint
            || now.configuration_fingerprint != self.original.configuration_fingerprint
            || now.operation_key != self.original.operation_key
            || now.fingerprint != self.original.fingerprint
            || row.status != "executing"
            || !row.unexpired
            || !row.authorized()
            || row.mode != now.mode()
            || row.policy_source != now.policy_source
            || row.configuration_fingerprint != now.configuration_fingerprint
            || row.fingerprint != now.fingerprint
            || row.remember_configuration_fingerprint.as_deref()
                != Some(now.remember_fingerprint.as_str())
        {
            return Err(DENY);
        }
        decision(db, now.owner.user_id).await
    }

    async fn finish(
        &self,
        pool: &PgPool,
        key: &Encryption,
        bytes: Vec<u8>,
    ) -> Result<Value, InferenceError> {
        let jpeg = avatars::delegated_jpeg(bytes).await.ok_or(DENY)?;
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        let value = avatars::publish_delegated(
            &mut tx,
            self.target.ok_or(DENY)?,
            self.original.owner.user_id,
            jpeg,
        )
        .await
        .map_err(storage)?;
        let DirectoryApprovalInput::AgentAdmin(change) = &self.proposal.arguments else {
            return Err(DENY);
        };
        let (_, after) = change
            .validate(&mut tx, self.proposal.agent_id, self.proposal.scope)
            .await?;
        // Generated portraits complete outside the usual Agent edit path.
        // Publish the directory change only with the durable receipt.
        self.record_in(&mut tx, key, &value, &after).await?;
        crate::core::store::commit(tx, pool, &["agents"]).await.map_err(storage)?;
        Ok(value)
    }

    async fn refresh_catalogues(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
        ids: Vec<i32>,
    ) -> Result<Value, InferenceError> {
        use tokio::time::{Duration, Instant, timeout_at};
        let state = crate::core::http::AppState {
            pool: pool.clone(),
            encryption: Some(std::sync::Arc::new(key.clone())),
            secure_cookies: false,
            shutdown,
        };
        let mut batch = crate::app::connection::CatalogueRefresh::default();
        let deadline = Instant::now() + Duration::from_secs(20);
        for (index, &id) in ids.iter().enumerate() {
            let attempt = async {
                let mut tx = pool.begin().await.map_err(storage)?;
                self.recheck(&mut tx, key).await?;
                tx.commit().await.map_err(storage)?;
                Ok::<_, InferenceError>(batch.agent(&state, id).await)
            };
            match timeout_at(deadline, attempt).await {
                Ok(Ok(Ok(()))) => (),
                Ok(Err(error)) => return Err(error),
                Ok(Ok(Err(_))) => return Ok(batch.outcome(&ids[index..], Some("catalog_refresh_failed"))),
                Err(_) => return Ok(batch.outcome(&ids[index..], Some("catalog_refresh_timeout"))),
            }
        }
        Ok(batch.outcome(&[], None))
    }

    // The inference worker can dispatch tools itself. Erase the recursive
    // future at the boundary between approved tools and model execution.
    fn lab_dataset<'a>(
        &'a self,
        pool: &'a PgPool,
        key: &'a Encryption,
        shutdown: CancellationToken,
        job: lab_generation::Job,
    ) -> futures_util::future::BoxFuture<'a, Result<Value, InferenceError>> {
        Box::pin(self.generate_dataset(pool, key, shutdown, job))
    }

    async fn generate_dataset(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
        job: lab_generation::Job,
    ) -> Result<Value, InferenceError> {
        let DirectoryApprovalInput::Service(change) = &self.proposal.arguments else {
            return Err(DENY);
        };
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        let agent = self.proposal.agent_id;
        let result = match job {
            lab_generation::Job::Replay(value) => value,
            lab_generation::Job::Generate(plan) => {
                tx.commit().await.map_err(storage)?;
                let state = crate::core::http::AppState {
                    pool: pool.clone(),
                    encryption: Some(std::sync::Arc::new(key.clone())),
                    secure_cookies: false,
                    shutdown: shutdown.clone(),
                };
                let cases = tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return Err(DENY),
                    result = Box::pin(plan.execute(&state, self.id)) => result?,
                };
                tx = pool.begin().await.map_err(storage)?;
                self.recheck(&mut tx, key).await?;
                lab_generation::publish(&mut tx, agent, change.work, &change.args, self.id, cases).await?
            }
        };
        let after = change.snapshot(&mut tx, agent, self.proposal.scope, key).await?;
        self.record(tx, key, result, after).await
    }

    async fn diagnose(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
        job: Probe,
    ) -> Result<Value, InferenceError> {
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        tx.commit().await.map_err(storage)?;
        let structured = matches!(job, Probe::Catalogue(_));
        let cancellation = shutdown.clone();
        let execute = async move {
            match job {
                Probe::Diagnostic(test) => Ok(test.execute(pool).await),
                Probe::Catalogue(sync) => sync.execute().await,
                Probe::Refresh(ids) => Box::pin(self.refresh_catalogues(pool, key, cancellation, ids)).await,
            }
        };
        let value =
            tokio::select! {biased; _=shutdown.cancelled()=>return Err(DENY),v=execute=>v? };
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        let DirectoryApprovalInput::Service(change) = &self.proposal.arguments else {
            return Err(DENY);
        };
        let after = change
            .snapshot(&mut tx, self.proposal.agent_id, self.proposal.scope, key)
            .await?;
        let result = self.record(tx, key, value, after).await?;
        Ok(if structured {
            result
        } else {
            Value::String(result.to_string())
        })
    }

    async fn files(&self, pool: &PgPool, key: &Encryption) -> Result<Value, InferenceError> {
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        let DirectoryApprovalInput::Service(change) = &self.proposal.arguments else {
            return Err(DENY);
        };
        let ServiceChange::Skill(op) = change.op else {
            return Err(DENY);
        };
        let caller = self.proposal.agent_id;
        let before = change
            .snapshot(&mut tx, caller, self.proposal.scope, key)
            .await?;
        let (value, pending) = crate::app::skill::change::files::stage(
            &mut tx,
            caller,
            op,
            &change.args,
            &before["reference_before"],
        )
        .await?;
        let after = change
            .snapshot(&mut tx, caller, self.proposal.scope, key)
            .await?;
        self.record_in(&mut tx, key, &value, &after).await?;
        pending.commit(tx, pool).await?;
        Ok(value)
    }

    async fn record(
        &self,
        mut tx: Tx<'_>,
        key: &Encryption,
        value: Value,
        after: Value,
    ) -> Result<Value, InferenceError> {
        self.record_in(&mut tx, key, &value, &after).await?;
        tx.commit().await.map_err(storage)?;
        Ok(value)
    }

    async fn record_in(
        &self,
        tx: &mut Tx<'_>,
        key: &Encryption,
        value: &Value,
        after: &Value,
    ) -> Result<(), InferenceError> {
        let content=if self.proposal.service_skill().is_some()
            || matches!(self.proposal.read(), Action::SearchWeb | Action::Service(ServiceChange::GenerateImage)){
            value.as_str().ok_or(DENY)?.to_owned()
        }else{value.to_string()};
        if let Some(effect) = &self.effect {
            let held = waiting_tool(tx, key, effect.source.work_id, self.id, true)
                .await?
                .ok_or(DENY)?;
            tool_effects::finish(
                tx,
                &held.claim,
                &effect.call,
                &effect.binding,
                &Value::String(content.clone()),
            )
            .await?;
        }
        let receipt = DirectoryReceipt {
            request_id: self.id,
            operation_id: self.proposal.operation_id,
            operation_key: self.original.operation_key.clone(),
            arguments_fingerprint: self.original.fingerprint.clone(),
            configuration_fingerprint: self.original.configuration_fingerprint.clone(),
            content,
            members_v1: None,
            account_after: Some(fingerprint(key, &after)?),
        };
        let sealed =
            key.encrypt(&serde_json::to_string(&receipt).map_err(|_| InferenceError::Storage)?);
        let done=sqlx::query("UPDATE public.service_action_authorizations SET status='completed',
            encrypted_arguments=NULL,encrypted_receipt=$2,finished_at=clock_timestamp()
            WHERE id=$1 AND status='executing' AND (expires_at IS NULL OR expires_at>clock_timestamp())")
            .bind(self.id).bind(sealed).execute(&mut **tx).await.map_err(storage)?;
        if done.rows_affected() != 1 {
            return Err(DENY);
        }
        Ok(())
    }

    async fn run(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
        prepared: Prepared,
    ) -> Result<Value, InferenceError> {
        let bytes = match prepared
            .dispatch(pool.clone(), shutdown.clone())
            .await
            .map_err(rejected)?
        {
            Dispatch::Generated(bytes) => bytes,
            Dispatch::Retry(retry) => {
                let mut tx = pool.begin().await.map_err(storage)?;
                self.recheck(&mut tx, key).await?;
                let prepared = retry.admit_in(&mut tx, Some(key)).await.map_err(rejected)?;
                tx.commit().await.map_err(storage)?;
                match prepared
                    .dispatch(pool.clone(), shutdown)
                    .await
                    .map_err(rejected)?
                {
                    Dispatch::Generated(bytes) => bytes,
                    Dispatch::Retry(_) => return Err(DENY),
                }
            }
        };
        #[cfg(target_os="linux")]
        if let DirectoryApprovalInput::Service(change)=&self.proposal.arguments && change.op==ServiceChange::GenerateImage{
            let image=tokio::task::spawn_blocking(move||crate::app::image::native::Source::parse(bytes)).await.map_err(|_|DENY)?.map_err(|_|DENY)?;
            let mut tx=pool.begin().await.map_err(storage)?;
            Box::pin(self.recheck(&mut tx,key)).await?;
            let caller=self.proposal.agent_id;
            let response=Box::pin(generation::delegated::publish(&mut tx,caller,self.id,change.work,image)).await?;
            let snapshot=Box::pin(change.snapshot(&mut tx,caller,self.proposal.scope,key)).await?;
            let proof=Box::pin(generation::delegated::after(&mut tx,caller,self.id,snapshot)).await?;
            return self.record(tx,key,response,proof).await;
        }
        self.finish(pool, key, bytes).await
    }
}

impl Job {
    pub(crate) async fn execute(
        self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
    ) -> Result<Value, InferenceError> {
        let Self { prepared, claim } = self;
        let mut external_started=false;
        let result = match prepared {
            Preparation::Connected(plan) => Box::pin(claim.connected(pool,key,shutdown,plan,&mut external_started)).await,
            Preparation::ServiceSkill => Box::pin(claim.service_skill(pool,key,shutdown)).await,
            Preparation::Console(plan) => Box::pin(claim.console(pool, key, shutdown, plan, &mut external_started)).await,
            Preparation::Browser(plan) => Box::pin(claim.browser(pool, key, shutdown, plan)).await,
            Preparation::Search(plan) => claim.search(pool, key, shutdown, plan).await,
            Preparation::Mail(plan) => claim.mail(pool, key, shutdown, *plan,&mut external_started).await,
            #[cfg(target_os="linux")]
            Preparation::PdfPage=>Box::pin(claim.pdf_page(pool,key,shutdown)).await,
            Preparation::File(plan) => Box::pin(claim.file(pool, key, shutdown, *plan, &mut external_started)).await,
            Preparation::SkillFiles => claim.files(pool, key).await,
            Preparation::Portrait(image) => claim.run(pool, key, shutdown, image).await,
            #[cfg(target_os = "linux")]
            Preparation::AudioMessage => Box::pin(claim.send_audio(pool, key, shutdown)).await,
            Preparation::LabDataset(job) => claim.lab_dataset(pool, key, shutdown, job).await,
            Preparation::Probe(test) => claim.diagnose(pool, key, shutdown, test).await,
        };
        if result.is_err() {
            // An interrupted call is terminal. Physical charges stay in the
            // LLM journal, and a lost response must not start another call.
            sqlx::query("UPDATE public.service_action_authorizations SET status=$2,finished_at=clock_timestamp(),
                encrypted_arguments=NULL WHERE id=$1 AND status='executing'")
                .bind(claim.id).bind(if external_started{"outcome_unknown"}else{"failed"}).execute(pool).await.map_err(storage)?;
        }
        result
    }
}

impl Claim {
    async fn mail(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
        plan: crate::bridge::mail::agent::Plan,
        imap_started:&mut bool,
    ) -> Result<Value, InferenceError> {
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        if shutdown.is_cancelled() {
            return Err(DENY);
        }
        if plan.requires_source(){
            tx.commit().await.map_err(storage)?;
            Box::pin(plan.verify_source()).await?;
            tx=pool.begin().await.map_err(storage)?;
            self.recheck(&mut tx,key).await?;
            if shutdown.is_cancelled(){return Err(DENY)}
        }
        plan.claim_edit(&mut tx,self.id).await?;
        tx.commit().await.map_err(storage)?;
        // Finish a started IMAP operation even during shutdown. The executing
        // claim prevents replay if the process dies before the server replies.
        *imap_started=true;
        let archive=plan.archive();
        let mut result = plan.apply_edit(pool).await?;
        let mut tx = pool.begin().await.map_err(storage)?;
        self.recheck(&mut tx, key).await?;
        if let Some(sent)=archive && crate::bridge::mail::agent::Archive::needed(&result){
            tx.commit().await.map_err(storage)?;
            result=Box::pin(sent.save(result)).await;
            tx=pool.begin().await.map_err(storage)?;
            self.recheck(&mut tx,key).await?;
        }
        self.record(tx, key, result, self.proposal.arguments.value()?)
            .await
    }
}
