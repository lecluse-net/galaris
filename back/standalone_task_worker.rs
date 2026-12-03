//! Compose the standalone Task and LLM ports without starting a Python host.

use std::ffi::OsString;
use std::time::Duration;

use galaris_conversation::ConversationAuthorization;
use galaris_database::{Connection, Error, PgConnection, PgPool, Postgres, Settings, Transaction, query_scalar};
use galaris_llm::standalone_responses::{Completed, State, Submission};
use galaris_params::ParameterEncryption;
use galaris_task::{archive_transport, force_termination, native_call_recovery::Authority, native_cancel, pause_transport};
use galaris_task::standalone_execution::{
    self as task, Admission, Claim, Next, Pending, RequesterPolicy, StandalonePage, StandaloneScan,
    StandaloneCandidate,
};
use tokio::sync::watch;

use super::native_worker_thread::LocalWorker;

struct LiveRequester;

impl RequesterPolicy for LiveRequester {
    async fn allow(tx: &mut Transaction<'_, Postgres>, requester: i32) -> Result<bool, Error> {
        galaris_authorize::role_privileges::lock_effective_privilege(tx, requester, None, "TASK_EDIT").await
    }

    async fn allow_recovery(tx: &mut Transaction<'_, Postgres>, proof: &Authority) -> Result<bool, Error> {
        if !galaris_user::access::lock_bound_credential(tx, proof.user_id, &proof.credential).await? {
            return Ok(false);
        }
        if let Some(assignment) = proof.assignment_id {
            let Some(role) = proof.role_id else { return Ok(false) };
            if query_scalar::<_, i32>(
                "SELECT id FROM public.assignments WHERE id=$1 AND user_id=$2 AND role_id=$3
                    AND deleted_at IS NULL FOR SHARE",
            ).bind(assignment).bind(proof.user_id).bind(role)
                .fetch_optional(&mut **tx).await?.is_none()
            {
                return Ok(false);
            }
        }
        let allowed = galaris_authorize::role_privileges::lock_effective_privilege(
            tx, proof.user_id, proof.role_id, "TASK_EDIT",
        ).await?;
        if !allowed || !proof.global {
            return Ok(allowed);
        }
        galaris_authorize::role_privileges::lock_effective_privilege(
            tx, proof.user_id, proof.role_id, "AGENT_MANAGE_ALL",
        ).await
    }
}

impl galaris_task::standalone_legacy_terminal::ReadPolicy for LiveRequester {
    async fn lock_task_get_account(
        tx: &mut Transaction<'_, Postgres>, agent: i32,
    ) -> Result<Option<(i32, i32)>, Error> {
        Ok(galaris_services::function_policy::lock_native_task_get(tx, agent).await?
            .map(|account| (account.service, account.connection)))
    }

    async fn lock_file_read_account(
        tx: &mut Transaction<'_, Postgres>, agent: i32,
    ) -> Result<Option<(i32, i32)>, Error> {
        Ok(galaris_services::function_policy::lock_native_file_read(tx, agent).await?
            .map(|account| (account.service, account.connection)))
    }
}

fn valid_task(task: &str) -> bool {
    task.len() == 36 && task.bytes().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) { byte == b'-' } else { byte.is_ascii_hexdigit() }
    })
}

fn configuration() -> Result<(Settings, ParameterEncryption), String> {
    let settings = Settings::from_environment()?;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .map_err(|_| "ENCRYPTION_MASTER_KEY is required for standalone Task execution")?;
    if std::env::var("APP_ENV").as_deref() != Ok("dev") && master.trim().chars().count() < 32 {
        return Err("ENCRYPTION_MASTER_KEY does not meet the native execution requirements".into());
    }
    let encryption = ParameterEncryption::new(&master)
        .map_err(|_| "invalid master key for standalone Task execution")?;
    Ok((settings, encryption))
}

pub fn run(args: Vec<OsString>) -> i32 {
    let [flag, id] = args.as_slice() else {
        eprintln!("Usage: galaris-runtime task-execute-native --task UUID");
        return 2;
    };
    let Some(id) = id.to_str().filter(|id| flag == "--task" && valid_task(id)) else {
        eprintln!("Usage: galaris-runtime task-execute-native --task UUID");
        return 2;
    };
    let outcome = (|| {
        let (settings, encryption) = configuration()?;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
            .map_err(|_| "could not initialize standalone Task execution")?;
        runtime.block_on(execute(&settings, &encryption, &id.to_ascii_lowercase()))
    })();
    match outcome {
        Ok((state, exit)) => {
            println!("{}", serde_json::json!({"state": state}));
            exit
        }
        Err(error) => {
            eprintln!("Standalone Task execution failed: {error}");
            1
        }
    }
}

pub(super) fn start_scheduler() -> Result<LocalWorker, String> {
    let (settings, encryption) = configuration()?;
    // The existing call settlement port permits synchronous non-Send
    // evidence callbacks. Own a local runtime without blocking HTTP and never
    // spawn a subprocess to emulate that port.
    LocalWorker::spawn("galaris-standalone-task", "standalone Task scheduler", move |halt| async move {
        schedule(settings, encryption, halt).await;
        Ok(())
    })
}

struct Backoff {
    minimum: Duration,
    maximum: Duration,
    next: Duration,
}

impl Backoff {
    fn new(minimum_ms: u64, maximum_ms: u64) -> Self {
        let minimum = Duration::from_millis(minimum_ms);
        Self { minimum, maximum: Duration::from_millis(maximum_ms), next: minimum }
    }

    fn wait(&mut self) -> Duration {
        let current = self.next;
        self.next = (current * 2).min(self.maximum);
        current
    }

    fn reset(&mut self) {
        self.next = self.minimum;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_backoff_is_bounded_and_resets_after_progress() {
        let mut backoff = Backoff::new(100, 500);
        for expected in [100, 200, 400, 500, 500] {
            assert_eq!(backoff.wait(), Duration::from_millis(expected));
        }
        backoff.reset();
        assert_eq!(backoff.wait(), Duration::from_millis(100));
    }
}

fn stopping(halt: &watch::Receiver<bool>) -> bool {
    *halt.borrow() || halt.has_changed().is_err()
}

async fn stopped(halt: &mut watch::Receiver<bool>) {
    while !stopping(halt) && halt.changed().await.is_ok() {}
}

async fn pause(halt: &mut watch::Receiver<bool>, duration: Duration) {
    tokio::select! {
        biased;
        () = stopped(halt) => (),
        () = tokio::time::sleep(duration) => (),
    }
}

async fn page(
    settings: &Settings,
    cursor: &mut Option<StandaloneScan>,
    scanner: &mut Option<PgConnection>,
) -> Result<StandalonePage, String> {
    let db = match scanner {
        Some(db) => db,
        None => scanner.insert(settings.connect_for_write("galaris-standalone-task-scan").await?),
    };
    let scan = match cursor {
        Some(scan) => scan,
        None => cursor.insert(StandaloneScan::begin(db).await.map_err(|error| settings.diagnostic(&error))?),
    };
    scan.next(db).await.map_err(|error| settings.diagnostic(&error))
}

async fn schedule(settings: Settings, encryption: ParameterEncryption, mut halt: watch::Receiver<bool>) {
    use super::standalone_wakeup::{self, Wake};

    let mut idle = Backoff::new(100, 2_000);
    let mut errors = Backoff::new(250, 8_000);
    let mut cursor = None;
    let mut scanner = None;
    let mut changed = false;
    let mut hints = standalone_wakeup::subscribe(&settings);
    let mut pending_hint = None;
    while !stopping(&halt) {
        // Prioritize at most one committed hint per bounded scan window.
        // The normal claim still owns scope, budget, lease and receipt checks.
        if let Some(hint) = pending_hint.take().or_else(|| hints.try_recv().ok()) {
            idle.reset();
            if let Wake::Resume(task) = hint {
                changed |= schedule_task(&settings, &encryption, &task).await;
            }
        }
        let batch = tokio::select! {
            biased;
            () = stopped(&mut halt) => break,
            batch = page(&settings, &mut cursor, &mut scanner) => batch,
        };
        let batch = match batch {
            Ok(batch) => { errors.reset(); batch }
            Err(error) => {
                eprintln!("Standalone Task scan failed: {error}");
                scanner = None;
                pause(&mut halt, errors.wait()).await;
                continue;
            }
        };
        for candidate in batch.candidates {
            if stopping(&halt) { return; }
            // Never interrupt a slot after starting its fenced execution.
            // Transport, attempt and accounting are the same as the one-shot
            // operator path. A process kill leaves their recoverable DB evidence.
            changed |= match candidate {
                StandaloneCandidate::Direct(id) => schedule_task(&settings, &encryption, &id).await,
                StandaloneCandidate::Plan(root) => {
                    match super::standalone_plan_worker::execute::<LiveRequester>(&settings, &encryption, &root).await {
                        Ok(progress) => progress,
                        Err(error) => {
                            eprintln!("Standalone PLAN scheduling failed: {error}");
                            false
                        }
                    }
                }
            };
        }
        if batch.end {
            cursor = None;
            if changed { idle.reset(); }
            changed = false;
            tokio::select! {
                biased;
                () = stopped(&mut halt) => break,
                hint = hints.recv(), if !hints.is_closed() => pending_hint = hint,
                () = tokio::time::sleep(idle.wait()) => (),
            }
        } else {
            // Yield between bounded raw windows even when no work is eligible.
            pause(&mut halt, Duration::from_millis(10)).await;
        }
    }
}

async fn schedule_task(settings: &Settings, encryption: &ParameterEncryption, task: &str) -> bool {
    match execute(settings, encryption, task).await {
        Ok(("completed" | "failed", _)) => true,
        Ok(_) => false,
        Err(error) => {
            eprintln!("Standalone Task scheduling failed: {error}");
            false
        }
    }
}

type InterruptTx = Transaction<'static, Postgres>;

enum Interrupt {
    Archive(InterruptTx, archive_transport::Pending),
    Cancel(InterruptTx, native_cancel::Pending, native_cancel::Vote),
    Force(InterruptTx, force_termination::Pending, force_termination::Vote),
    Pause(InterruptTx, pause_transport::Pending, pause_transport::Vote),
    Recovery(InterruptTx, Pending),
}

async fn ready_archive(pool: &PgPool, claim: &Claim) -> Result<Option<Interrupt>, Error> {
    let pending = {
        let mut reader = pool.acquire().await?;
        archive_transport::pending(&mut reader, claim).await?
    };
    let Some(pending) = pending else { return Ok(None) };
    let mut tx = pool.begin().await?;
    if archive_transport::lock_requested::<LiveRequester>(&mut tx, claim, &pending).await? {
        return Ok(Some(Interrupt::Archive(tx, pending)));
    }
    tx.commit().await?; // A refusal is durable, but did not close the transport.
    Ok(None)
}

async fn ready_pause(pool: &PgPool, claim: &Claim) -> Result<Option<Interrupt>, Error> {
    let pending = {
        let mut reader = pool.acquire().await?;
        pause_transport::pending(&mut reader, claim).await?
    };
    let Some(pending) = pending else { return Ok(None) };
    let mut tx = pool.begin().await?;
    let vote = pause_transport::vote::<LiveRequester>(&mut tx, claim, &pending).await?;
    if matches!(vote, pause_transport::Vote::No) {
        tx.commit().await?;
        return Ok(None);
    }
    Ok(Some(Interrupt::Pause(tx, pending, vote)))
}

async fn ready_cancel(pool: &PgPool, claim: &Claim) -> Result<Option<Interrupt>, Error> {
    let pending = {
        let mut reader = pool.acquire().await?;
        native_cancel::pending(&mut reader, claim).await?
    };
    let Some(pending) = pending else { return Ok(None) };
    let mut tx = pool.begin().await?;
    let vote = native_cancel::vote(&mut tx, claim, &pending).await?;
    if matches!(vote, native_cancel::Vote::No) {
        tx.rollback().await?;
        return Ok(None);
    }
    Ok(Some(Interrupt::Cancel(tx, pending, vote)))
}

async fn ready_force(pool: &PgPool, claim: &Claim) -> Result<Option<Interrupt>, Error> {
    let pending = {
        let mut reader = pool.acquire().await?;
        force_termination::pending(&mut reader, claim).await?
    };
    let Some(pending) = pending else { return Ok(None) };
    let mut tx = pool.begin().await?;
    let vote = force_termination::vote(&mut tx, claim, &pending).await?;
    if matches!(vote, force_termination::Vote::No) {
        tx.rollback().await?;
        return Ok(None);
    }
    Ok(Some(Interrupt::Force(tx, pending, vote)))
}

async fn observe_interrupt(pool: &PgPool, claim: &Claim) -> Result<Interrupt, Error> {
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        // Archival, cancel and pause supersede merely queued manual recovery.
        // An older decision that already holds the Task fence wins normally.
        if let Some(force) = ready_force(pool, claim).await? {
            return Ok(force);
        }
        if let Some(archive) = ready_archive(pool, claim).await? {
            return Ok(archive);
        }
        if let Some(cancel) = ready_cancel(pool, claim).await? {
            return Ok(cancel);
        }
        if let Some(pause) = ready_pause(pool, claim).await? {
            return Ok(pause);
        }
        let pending = {
            let mut reader = pool.acquire().await?;
            task::pending(&mut reader, claim).await?
        };
        let Some(pending) = pending else { continue };
        let mut tx = pool.begin().await?;
        if task::live_interrupt::<LiveRequester>(&mut tx, claim, &pending).await? {
            return Ok(Interrupt::Recovery(tx, pending));
        }
        // A refusal is durable but leaves the local I/O running.
        tx.commit().await?;
    }
}

enum Delivery {
    Complete(Completed),
    Cancelled,
    Forced,
    Paused,
    Interrupted,
}

async fn record_interrupt(settings: &Settings, claim: &Claim, decision: Interrupt) -> Result<Delivery, String> {
    let diagnostic = |error| settings.diagnostic(&error);
    match decision {
        Interrupt::Archive(mut tx, pending) => {
            Completed::archived_transport_stop().record::<super::FailureWriter>(&mut tx, settings, claim.run.clone()).await?;
            if !archive_transport::acknowledge_transport_closed(&mut tx, claim, &pending).await.map_err(diagnostic)? {
                return Err("Archive cannot confirm its exact transport receipt".into());
            }
            tx.commit().await.map_err(diagnostic)?;
            Ok(Delivery::Interrupted)
        }
        Interrupt::Cancel(mut tx, pending, vote) => {
            if matches!(vote, native_cancel::Vote::Running) {
                Completed::cancelled_task_transport_stop().record::<super::FailureWriter>(&mut tx, settings, claim.run.clone()).await?;
            }
            native_cancel::acknowledge(&mut tx, claim, &pending).await.map_err(diagnostic)?;
            tx.commit().await.map_err(diagnostic)?;
            Ok(Delivery::Cancelled)
        }
        Interrupt::Force(mut tx, pending, vote) => {
            if matches!(vote, force_termination::Vote::Running) {
                Completed::forced_task_transport_stop().record::<super::FailureWriter>(&mut tx, settings, claim.run.clone()).await?;
            }
            force_termination::acknowledge(&mut tx, claim, &pending).await.map_err(diagnostic)?;
            tx.commit().await.map_err(diagnostic)?;
            Ok(Delivery::Forced)
        }
        Interrupt::Pause(mut tx, pending, vote) => {
            if matches!(vote, pause_transport::Vote::Running) {
                Completed::paused_transport_stop().record::<super::FailureWriter>(&mut tx, settings, claim.run.clone()).await?;
            }
            pause_transport::acknowledge(&mut tx, claim, &pending).await.map_err(diagnostic)?;
            tx.commit().await.map_err(diagnostic)?;
            Ok(Delivery::Paused)
        }
        Interrupt::Recovery(mut tx, pending) => {
            Completed::interrupted().record::<super::FailureWriter>(&mut tx, settings, claim.run.clone()).await?;
            task::accept_interrupt(&mut tx, claim, &pending).await.map_err(diagnostic)?;
            tx.commit().await.map_err(diagnostic)?;
            Ok(Delivery::Interrupted)
        }
    }
}

async fn deliver(
    settings: &Settings, claim: &Claim, submission: Submission,
) -> Result<Delivery, String> {
    let control = settings.write_pool("galaris-standalone-task-recovery", 1, Duration::from_secs(2))?;
    // Admission may commit immediately before an already authorized stop.
    // In that case the unpolled submission is a real no-send proof.
    let diagnostic = |error| settings.diagnostic(&error);
    let decision = if let Some(force) = ready_force(&control, claim).await.map_err(diagnostic)? {
        Some(force)
    } else if let Some(archive) = ready_archive(&control, claim).await.map_err(diagnostic)? {
        Some(archive)
    } else if let Some(cancel) = ready_cancel(&control, claim).await.map_err(diagnostic)? {
        Some(cancel)
    } else {
        ready_pause(&control, claim).await.map_err(diagnostic)?
    };
    if let Some(decision) = decision {
        drop(submission);
        return record_interrupt(settings, claim, decision).await;
    }
    let mut transport = Box::pin(submission.send());
    tokio::select! {
        biased;
        complete = &mut transport => Ok(Delivery::Complete(complete)),
        decision = observe_interrupt(&control, claim) => {
            let decision = match decision {
                Ok(decision) => decision,
                Err(error) => {
                    // Control failure is not evidence that an effect stopped.
                    eprintln!("Standalone Task recovery check failed: {}", settings.diagnostic(&error));
                    return Ok(Delivery::Complete(transport.await));
                }
            };
            // The currently-held Task, attempt and physical call locks fence
            // this decision. Close real local I/O before writing either receipt.
            drop(transport);
            record_interrupt(settings, claim, decision).await
        }
    }
}

async fn force_after_completion(
    pg: &mut PgConnection, settings: &Settings, claim: &Claim,
) -> Result<bool, String> {
    let diagnostic = |error| settings.diagnostic(&error);
    let Some(pending) = force_termination::pending(pg, claim).await.map_err(diagnostic)? else { return Ok(false) };
    let mut tx = pg.begin().await.map_err(diagnostic)?;
    if !matches!(force_termination::vote(&mut tx, claim, &pending).await.map_err(diagnostic)?, force_termination::Vote::Closed) {
        tx.rollback().await.map_err(diagnostic)?;
        return Ok(false);
    }
    force_termination::acknowledge(&mut tx, claim, &pending).await.map_err(diagnostic)?;
    tx.commit().await.map_err(diagnostic)?;
    Ok(true)
}

async fn cancel_after_completion(
    pg: &mut PgConnection, settings: &Settings, claim: &Claim,
) -> Result<bool, String> {
    let diagnostic = |error| settings.diagnostic(&error);
    let Some(pending) = native_cancel::pending(pg, claim).await.map_err(diagnostic)? else { return Ok(false) };
    let mut tx = pg.begin().await.map_err(diagnostic)?;
    if !matches!(native_cancel::vote(&mut tx, claim, &pending).await.map_err(diagnostic)?, native_cancel::Vote::Closed) {
        tx.rollback().await.map_err(diagnostic)?;
        return Ok(false);
    }
    native_cancel::acknowledge(&mut tx, claim, &pending).await.map_err(diagnostic)?;
    tx.commit().await.map_err(diagnostic)?;
    Ok(true)
}

/// If the network result won the race, keep its actual physical receipt.
/// Re-check an exact pause before a worker exits on the pending hold fence.
async fn pause_after_completion(
    pg: &mut PgConnection, settings: &Settings, claim: &Claim,
) -> Result<bool, String> {
    let diagnostic = |error| settings.diagnostic(&error);
    let Some(pending) = pause_transport::pending(pg, claim).await.map_err(diagnostic)? else {
        return Ok(false);
    };
    let mut tx = pg.begin().await.map_err(diagnostic)?;
    let closed = matches!(pause_transport::vote::<LiveRequester>(&mut tx, claim, &pending).await.map_err(diagnostic)?,
        pause_transport::Vote::Closed);
    if closed {
        pause_transport::acknowledge(&mut tx, claim, &pending).await.map_err(diagnostic)?;
    }
    tx.commit().await.map_err(diagnostic)?;
    Ok(closed)
}

async fn execute(
    settings: &Settings,
    encryption: &ParameterEncryption,
    id: &str,
) -> Result<(&'static str, i32), String> {
    let diagnostic = |error| settings.diagnostic(&error);
    let mut pg = settings.connect_for_write("galaris-standalone-task").await?;
    let mut tx = pg.begin().await.map_err(diagnostic)?;
    if galaris_task::standalone_legacy_terminal::apply::<LiveRequester>(&mut tx, id).await.map_err(diagnostic)? {
        tx.commit().await.map_err(diagnostic)?;
        return Ok(("completed", 0));
    }
    let claim = match task::claim::<LiveRequester>(&mut tx, id).await.map_err(diagnostic)? {
        Admission::Claimed(claim) => claim,
        Admission::Immutable => return Ok(("immutable", 0)),
        Admission::Busy => return Ok(("busy", 3)),
        Admission::Ineligible => return Ok(("ineligible", 3)),
        Admission::ProviderUnavailable => return Ok(("model_unavailable", 3)),
    };
    tx.commit().await.map_err(diagnostic)?;

    let mut tx = pg.begin().await.map_err(diagnostic)?;
    let step = task::next::<ConversationAuthorization, LiveRequester>(&mut tx, &claim, encryption)
        .await.map_err(diagnostic)?;
    if matches!(&step, Next::Send(_)) && (!archive_transport::advertise(&mut tx, &claim).await.map_err(diagnostic)?
        || !pause_transport::advertise(&mut tx, &claim).await.map_err(diagnostic)?
        || !native_cancel::advertise(&mut tx, &claim).await.map_err(diagnostic)?
        || !force_termination::advertise(&mut tx, &claim).await.map_err(diagnostic)?) {
        return Err("Standalone Task lost its transport-stop capability fence".into());
    }
    // No HTTP invocation is possible until the physical call row is committed.
    tx.commit().await.map_err(diagnostic)?;

    let (complete, rejection) = match step {
        Next::Send(submission) => match deliver(settings, &claim, submission).await? {
            Delivery::Complete(result) => (Some(result), None),
            Delivery::Cancelled => return Ok(("cancelled", 0)),
            Delivery::Forced => return Ok(("force_terminated", 0)),
            Delivery::Interrupted => (None, None),
            Delivery::Paused => return Ok(("paused", 0)),
        },
        Next::Receipt(State::Running | State::Ambiguous) => (Some(Completed::ambiguous()), None),
        Next::Receipt(State::Complete { .. } | State::Failed { .. } | State::Interrupted { .. } | State::Paused { .. }) => (None, None),
        Next::Receipt(State::Unsubmitted) => return Err("standalone Task returned no provider admission".into()),
        Next::Rejected(message) => (None, Some(message)),
        Next::Lost => return Ok(("lost_lease", 3)),
    };

    if let Some(complete) = complete {
        let mut tx = pg.begin().await.map_err(diagnostic)?;
        complete.record::<super::FailureWriter>(&mut tx, settings, claim.run.clone()).await?;
        tx.commit().await.map_err(diagnostic)?;
    }

    let mut tx = pg.begin().await.map_err(diagnostic)?;
    let mut applied = task::finish::<LiveRequester>(&mut tx, &claim, rejection.as_deref()).await.map_err(diagnostic)?;
    tx.commit().await.map_err(diagnostic)?;
    if applied.is_none() {
        if force_after_completion(&mut pg, settings, &claim).await? {
            return Ok(("force_terminated", 0));
        }
        if cancel_after_completion(&mut pg, settings, &claim).await? {
            return Ok(("cancelled", 0));
        }
        if pause_after_completion(&mut pg, settings, &claim).await? {
            return Ok(("paused", 0));
        }
        // A live revocation can refuse and remove the provisional hold while
        // we settle. Re-evaluate the exact old fence, never a new lease.
        let mut tx = pg.begin().await.map_err(diagnostic)?;
        applied = task::finish::<LiveRequester>(&mut tx, &claim, rejection.as_deref()).await.map_err(diagnostic)?;
        tx.commit().await.map_err(diagnostic)?;
    }
    Ok(match applied {
        Some(true) => ("completed", 0),
        Some(false) => ("failed", 1),
        None => ("lost_lease", 3),
    })
}
