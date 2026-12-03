//! Durable action obligations and phase admission, independent of handler runtime.

use std::collections::BTreeMap;

use galaris_database::{Connection, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::APPLICATION_NAME;
use crate::native_action::{Catalogue, Delta};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Action {
    pub(crate) key: String,
    pub(crate) phase: String,
    pub(crate) checksum: String,
    pub(crate) required: bool,
    pub(crate) compatible_checksums: Vec<String>,
}

impl Action {
    pub(crate) fn accepts(&self, checksum: &str) -> bool {
        self.checksum == checksum
            || self.compatible_checksums.iter().any(|value| value == checksum)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "owner", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Candidate {
    Python { action: Action, triggered: bool },
    Rust { key: String },
}

impl Candidate {
    fn resolve(&self, catalogue: &Catalogue, delta: &Delta) -> Result<(Action, bool), String> {
        Ok(match self {
            Self::Python { action, triggered } => {
                if catalogue.spec(&action.key).is_ok() {
                    return Err(format!("native DbAdmin action {:?} must use its compiled declaration", action.key));
                }
                (action.clone(), *triggered)
            }
            Self::Rust { key } => {
                let spec = catalogue.spec(key)?;
                (spec.journal(), spec.triggered(delta))
            }
        })
    }
}

pub(crate) struct ScheduledAction {
    pub(crate) action: Action,
    pub(crate) triggered: bool,
    pub(crate) native: bool,
}

pub(crate) fn resolve_schedule(
    candidates: &[Candidate], catalogue: &Catalogue, delta: &Delta,
) -> Result<Vec<ScheduledAction>, String> {
    let mut schedule = BTreeMap::new();
    for candidate in candidates {
        let (action, triggered) = candidate.resolve(catalogue, delta)?;
        let key = action.key.clone();
        let native = matches!(candidate, Candidate::Rust { .. });
        if schedule.insert(key.clone(), ScheduledAction { action, triggered, native }).is_some() {
            return Err(format!("duplicate DbAdmin action {key:?}"));
        }
    }
    Ok(schedule.into_values().collect())
}

pub(crate) async fn validate_schedule(database: &Settings, schedule: &[ScheduledAction]) -> Result<Vec<Validation>, String> {
    let registered: BTreeMap<_, _> = schedule.iter()
        .map(|entry| (entry.action.key.as_str(), &entry.action)).collect();
    Ok(unfinished(database).await?.into_iter().map(|record| {
        let mismatch = record.mismatch(registered.get(record.key.as_str()).copied());
        Validation { record, mismatch }
    }).collect())
}

#[derive(Serialize)]
pub(crate) struct PendingPreview {
    key: String,
    phase: String,
    status: String,
    checksum: String,
    required: Option<bool>,
    compiled: bool,
    mismatch: Option<Mismatch>,
}

impl PendingPreview {
    pub(crate) fn blocker(&self) -> Option<&str> {
        self.mismatch.is_some().then_some(self.key.as_str())
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn phase(&self) -> &str {
        &self.phase
    }

    pub(crate) fn compiled(&self) -> bool {
        self.compiled
    }
}

pub(crate) async fn ensure_no_pending_actions(database: &Settings) -> Result<(), String> {
    if let Some(record) = read_unfinished(database, true).await?.first() {
        return Err(format!("native startup refused unfinished DbAdmin action {:?}", record.key));
    }
    Ok(())
}

/// Inspect partial history without creating journal tables just to read it.
/// Do not project last_error, which can predate today's diagnostic redaction.
pub(crate) async fn preview_schedule(database: &Settings, schedule: &[ScheduledAction]) -> Result<Vec<PendingPreview>, String> {
    let declarations: BTreeMap<_, _> = schedule.iter()
        .map(|entry| (entry.action.key.as_str(), entry)).collect();
    let records = read_unfinished(database, true).await?;
    Ok(records.into_iter().map(|record| {
        let declaration = declarations.get(record.key.as_str()).copied();
        let mismatch = record.mismatch(declaration.map(|entry| &entry.action));
        PendingPreview {
            key: record.key, phase: record.phase, status: record.status,
            checksum: record.checksum, required: record.required,
            compiled: declaration.is_some_and(|entry| entry.native), mismatch,
        }
    }).collect())
}

/// A durable phase receipt must not silently skip a lost or retired action row.
pub(crate) async fn verify_phase_receipts(
    database: &Settings, actions: &[&Action],
) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    let names: Vec<_> = actions.iter().map(|action| action.key.as_str()).collect();
    let mut connection = database.connect_read_only(APPLICATION_NAME).await?;
    let rows = query("SELECT key, phase, checksum, status FROM public.dbadmin_actions WHERE key = ANY($1)")
        .bind(&names).fetch_all(&mut connection).await
        .map_err(|error| format!("verify DbAdmin phase receipts: {}", database.diagnostic(&error)))?;
    let mut stored = BTreeMap::new();
    for row in &rows {
        let value = |field| row.try_get::<&str, _>(field)
            .map_err(|error| format!("decode DbAdmin phase receipt: {}", database.diagnostic(&error)));
        stored.insert(value("key")?, (value("phase")?, value("checksum")?, value("status")?));
    }
    for action in actions {
        if !stored.get(action.key.as_str()).is_some_and(|(phase, checksum, status)| {
            *phase == action.phase && action.accepts(checksum)
                && matches!(*status, "running" | "deferred" | "failed" | "applied" | "already_satisfied")
        }) {
            return Err(format!("missing or changed DbAdmin phase receipt for {:?}", action.key));
        }
    }
    Ok(())
}

pub(crate) async fn stage_schedule(database: &Settings, schedule: &[ScheduledAction]) -> Result<(), String> {
    let actions: Vec<_> = schedule.iter().filter(|entry| entry.triggered)
        .map(|entry| entry.action.clone()).collect();
    persist(database, &actions, Status::Deferred, None, true).await
}

/// Create missing journal tables and stage the same obligations atomically.
/// Caller holds the monitored global lock and has checked unfinished history.
pub(crate) async fn stage_schedule_with_journal(database: &Settings, schedule: &[ScheduledAction]) -> Result<(), String> {
    let triggered: Vec<_> = schedule.iter().filter(|entry| entry.triggered).collect();
    if triggered.is_empty() {
        return Ok(());
    }
    let mut connection = database.connect_for_write(APPLICATION_NAME).await
        .map_err(|error| format!("open DbAdmin action staging: {error}"))?;
    let mut transaction = connection.begin().await
        .map_err(|error| format!("begin DbAdmin action staging: {}", database.diagnostic(&error)))?;
    let outcome = async {
        crate::postgres::bootstrap_journal_in(&mut transaction, database).await?;
        for entry in triggered {
            write(&mut transaction, database, &entry.action, Status::Deferred, None, true).await?;
        }
        Ok::<(), String>(())
    }.await;
    match outcome {
        Ok(()) => transaction.commit().await
            .map_err(|error| format!("commit DbAdmin action staging: {}", database.diagnostic(&error))),
        Err(cause) => match transaction.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\nrollback DbAdmin action staging: {}", database.diagnostic(&error))),
        },
    }
}

pub(crate) async fn admit_actions<'a>(
    database: &Settings, entries: impl Iterator<Item = &'a ScheduledAction>,
) -> Result<Vec<(&'a ScheduledAction, bool)>, String> {
    let records: BTreeMap<_, _> = unfinished(database).await?.into_iter()
        .map(|record| (record.key, record.checksum)).collect();
    Ok(entries.filter_map(|entry| {
        let revision = records.get(&entry.action.key);
        (entry.triggered || revision.is_some()).then(|| {
            (entry, revision.is_none_or(|checksum| entry.action.accepts(checksum)))
        })
    }).collect())
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Running,
    Deferred,
    Failed,
    Applied,
    AlreadySatisfied,
}

impl Status {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Deferred => "deferred",
            Self::Failed => "failed",
            Self::Applied => "applied",
            Self::AlreadySatisfied => "already_satisfied",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActionJournalRequest {
    database: Settings,
    request: Operation,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Validate { candidates: Vec<Candidate> },
    Stage { candidates: Vec<Candidate>, delta: Delta },
    Plan { candidates: Vec<Candidate>, delta: Delta },
    Prerequisites { requirements: Vec<String> },
    Completed { key: String },
    Record {
        action: Action,
        status: Status,
        error: Option<String>,
    },
}

#[derive(Serialize)]
struct Unfinished {
    key: String,
    phase: String,
    checksum: String,
    status: String,
    attempts: i32,
    last_error: Option<String>,
    #[serde(skip)]
    required: Option<bool>,
}

#[derive(Serialize)]
struct Mismatch {
    expected_checksum: Option<String>,
    fatal: bool,
}

#[derive(Serialize)]
pub(crate) struct Validation {
    record: Unfinished,
    mismatch: Option<Mismatch>,
}

impl Validation {
    pub(crate) fn fatal(&self) -> bool {
        self.mismatch.as_ref().is_some_and(|mismatch| mismatch.fatal)
    }

    pub(crate) fn incompatible(&self) -> bool {
        self.mismatch.is_some()
    }
}

impl Unfinished {
    fn mismatch(&self, action: Option<&Action>) -> Option<Mismatch> {
        if action.is_some_and(|action| action.accepts(&self.checksum)) {
            return None;
        }
        // Legacy rows without a revision use the current declaration when
        // available. A missing declaration and unknown criticality fails closed.
        let current_required = action.is_none_or(|action| action.required);
        Some(Mismatch {
            expected_checksum: action.map(|action| action.checksum.clone()),
            fatal: self.required.unwrap_or(current_required)
                || action.is_some_and(|action| action.required),
        })
    }
}

impl ActionJournalRequest {
    pub(crate) async fn run(&self, catalogue: &Catalogue) -> Result<Value, String> {
        let database = &self.database;
        Ok(match &self.request {
            Operation::Validate { candidates } => {
                let schedule = resolve_schedule(candidates, catalogue, &Delta::default())?;
                json!(validate_schedule(database, &schedule).await?)
            }
            Operation::Plan { candidates, delta } => {
                let schedule = resolve_schedule(candidates, catalogue, delta)?;
                let admitted: Vec<_> = admit_actions(database, schedule.iter()).await?.into_iter()
                    .map(|(entry, compatible)| json!({"key": entry.action.key, "compatible": compatible}))
                    .collect();
                json!(admitted)
            }
            Operation::Prerequisites { requirements } => {
                json!(missing(database, requirements).await?)
            }
            Operation::Completed { key } => json!(previously_completed(database, key).await?),
            Operation::Stage { candidates, delta } => {
                let schedule = resolve_schedule(candidates, catalogue, delta)?;
                stage_schedule(database, &schedule).await?;
                json!(true)
            }
            Operation::Record {
                action,
                status,
                error,
            } => {
                if catalogue.spec(&action.key).is_ok() {
                    return Err(format!("native DbAdmin action {:?} records its own receipt", action.key));
                }
                persist(database, std::slice::from_ref(action), *status, error.as_deref(), false)
                    .await?;
                json!(true)
            }
        })
    }
}

async fn unfinished(database: &Settings) -> Result<Vec<Unfinished>, String> {
    read_unfinished(database, false).await
}

async fn read_unfinished(database: &Settings, allow_legacy: bool) -> Result<Vec<Unfinished>, String> {
    let mut connection = database
        .connect_read_only(APPLICATION_NAME)
        .await
        .map_err(|error| format!("DbAdmin action journal read connection: {error}"))?;
    let has_revisions = if allow_legacy {
        let (actions, revisions): (bool, bool) = query(
            "SELECT to_regclass('public.dbadmin_actions') IS NOT NULL,
                    to_regclass('public.dbadmin_action_revisions') IS NOT NULL",
        ).try_map(|row: PgRow| Ok((row.try_get(0)?, row.try_get(1)?)))
            .fetch_one(&mut connection).await
            .map_err(|error| format!("read legacy DbAdmin journal structure: {}", database.diagnostic(&error)))?;
        if !actions {
            return Ok(Vec::new());
        }
        revisions
    } else {
        true
    };
    let sql = if has_revisions {
        "SELECT a.key, a.phase, a.checksum, a.status, a.attempts,
                CASE WHEN $1 THEN NULL ELSE a.last_error END AS last_error, r.required
         FROM public.dbadmin_actions a
         LEFT JOIN public.dbadmin_action_revisions r
              ON (r.action_key, r.checksum) = (a.key, a.checksum)
         WHERE a.status IN ('running', 'deferred', 'failed')
         ORDER BY a.key"
    } else {
        "SELECT a.key, a.phase, a.checksum, a.status, a.attempts,
                CASE WHEN $1 THEN NULL ELSE a.last_error END AS last_error, NULL::boolean AS required
         FROM public.dbadmin_actions a
         WHERE a.status IN ('running', 'deferred', 'failed')
         ORDER BY a.key"
    };
    let rows = query(sql).bind(allow_legacy)
    .try_map(|row: PgRow| {
        Ok(Unfinished {
            key: row.try_get("key")?,
            phase: row.try_get("phase")?,
            checksum: row.try_get("checksum")?,
            status: row.try_get("status")?,
            attempts: row.try_get("attempts")?,
            last_error: row.try_get("last_error")?,
            required: row.try_get("required")?,
        })
    })
    .fetch_all(&mut connection)
    .await
    .map_err(|error| format!("read unfinished DbAdmin actions: {}", database.diagnostic(&error)))?;
    Ok(rows)
}

pub(crate) const MISSING_PREREQUISITE: &str =
    "SELECT name FROM unnest($1::text[]) WITH ORDINALITY AS requirements(name, position)
     WHERE NOT EXISTS (
         SELECT 1 FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = split_part(name, '.', 1)
           AND (strpos(name, '.') = 0 OR column_name = split_part(name, '.', 2))
     ) ORDER BY position LIMIT 1";

async fn missing(database: &Settings, requirements: &[String]) -> Result<Option<String>, String> {
    if requirements.is_empty() {
        return Ok(None);
    }
    let mut connection = database
        .connect_read_only(APPLICATION_NAME)
        .await
        .map_err(|error| format!("DbAdmin action prerequisites connection: {error}"))?;
    query_scalar(MISSING_PREREQUISITE)
    .bind(requirements)
    .fetch_optional(&mut connection)
    .await
    .map_err(|error| format!("check DbAdmin action prerequisites: {}", database.diagnostic(&error)))
}

async fn previously_completed(database: &Settings, key: &str) -> Result<bool, String> {
    let mut connection = database
        .connect_read_only(APPLICATION_NAME)
        .await
        .map_err(|error| format!("DbAdmin action history connection: {error}"))?;
    // A formerly completed revision can now be deferred or running again. The
    // original completion still proves that an earlier import took place.
    query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.dbadmin_actions WHERE key = $1 AND finished_at IS NOT NULL)",
    )
    .bind(key)
    .fetch_one(&mut connection)
    .await
    .map_err(|error| format!("read DbAdmin action history: {}", database.diagnostic(&error)))
}

async fn persist(
    database: &Settings,
    actions: &[Action],
    status: Status,
    error: Option<&str>,
    staging: bool,
) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    let mut connection = database
        .connect_for_write(APPLICATION_NAME)
        .await
        .map_err(|error| format!("DbAdmin action journal write connection: {error}"))?;
    let mut transaction = connection
        .begin()
        .await
        .map_err(|error| format!("begin DbAdmin action journal: {}", database.diagnostic(&error)))?;
    for action in actions {
        if let Err(cause) = write(&mut transaction, database, action, status, error, staging).await {
            return match transaction.rollback().await {
                Ok(()) => Err(cause),
                Err(error) => Err(format!(
                    "{cause}\nrollback DbAdmin action journal: {}",
                    database.diagnostic(&error),
                )),
            };
        }
    }
    transaction
        .commit()
        .await
        .map_err(|error| format!("commit DbAdmin action journal: {}", database.diagnostic(&error)))
}

pub(crate) async fn write(
    transaction: &mut Transaction<'_, Postgres>,
    database: &Settings,
    action: &Action,
    status: Status,
    error: Option<&str>,
    staging: bool,
) -> Result<(), String> {
    // Admission and immutable revision are one statement. Staging never
    // replaces an open obligation (including its original failure evidence).
    let admitted = query_scalar::<_, String>(
        "WITH admitted AS (
            INSERT INTO public.dbadmin_actions AS prior
                (key, phase, checksum, status, attempts, last_error, started_at, finished_at)
            VALUES ($1, $2, $3, $4, CASE WHEN $4 = 'running' THEN 1 ELSE 0 END, $5,
                    CASE WHEN $4 = 'running' THEN now() END,
                    CASE WHEN $4 IN ('applied', 'already_satisfied') THEN now() END)
            ON CONFLICT (key) DO UPDATE SET
                phase = EXCLUDED.phase, checksum = EXCLUDED.checksum, status = EXCLUDED.status,
                attempts = prior.attempts + EXCLUDED.attempts, last_error = EXCLUDED.last_error,
                started_at = coalesce(EXCLUDED.started_at, prior.started_at),
                finished_at = coalesce(EXCLUDED.finished_at, prior.finished_at), updated_at = now()
            WHERE CASE WHEN $6 THEN prior.status NOT IN ('running', 'deferred', 'failed')
                       ELSE prior.checksum = EXCLUDED.checksum OR prior.checksum = ANY($7::text[])
                            OR prior.status IN ('applied', 'already_satisfied')
                  END
            RETURNING key, checksum
         ), revision AS (
            INSERT INTO public.dbadmin_action_revisions (action_key, checksum, required)
            SELECT key, checksum, $8 FROM admitted ON CONFLICT (action_key, checksum) DO NOTHING
         )
         SELECT key FROM admitted",
    )
    .bind(&action.key)
    .bind(&action.phase)
    .bind(&action.checksum)
    .bind(status.as_str())
    .bind(error)
    .bind(staging)
    .bind(&action.compatible_checksums)
    .bind(action.required)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|error| {
        format!("write DbAdmin action {:?}: {}", action.key, database.diagnostic(&error))
    })?;
    if admitted.is_none() && !staging {
        return Err(format!("DbAdmin action {:?} changed checksum while unfinished", action.key));
    }
    Ok(())
}
