//! Project Task progress without writing a database row for each fragment.

use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, Read, Write},
    time::SystemTime,
};

use chrono::{DateTime, Utc};
use galaris_database::{
    Connection, Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar,
    sanitize_jsonb,
};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::live_projection::ResultView;

const CAPACITY: usize = 32; // four host lanes bound the cache to at most 128 runs
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
const CHECKPOINT_INTERVAL: f64 = 1.0;

#[derive(Deserialize)]
struct Startup {
    database: Settings,
}

#[derive(Deserialize)]
struct Frame {
    size: usize,
    tick: f64,
    observed: bool,
}

#[derive(Clone, Debug, Deserialize, Hash, PartialEq, Eq)]
struct Key {
    task_id: String,
    run_id: String,
    attempt_id: Option<String>,
}

#[derive(Deserialize)]
struct Event {
    #[serde(flatten)]
    key: Key,
    sequence: u64,
    kind: Kind,
    message: Option<Value>,
    result: Option<ResultView>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Started,
    Message,
    Result,
    Failed,
    Cancelled,
}

impl Kind {
    fn terminal(self) -> bool {
        matches!(self, Self::Result | Self::Failed | Self::Cancelled)
    }
}

#[derive(Deserialize, Serialize)]
struct Snapshot {
    run_id: String,
    attempt_id: Option<String>,
    sequence: u64,
    result: ResultView,
    last_activity_at: DateTime<Utc>,
    #[serde(default)]
    terminal: bool,
}

struct Progress {
    result: ResultView,
    sequence: u64,
    durable_sequence: Option<u64>,
    actual_attempt: Option<String>,
    tick: f64,
    observed: bool,
    terminal: bool,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<Key, Progress>,
    order: VecDeque<Key>,
}

impl Cache {
    fn put(&mut self, key: Key, value: Progress) {
        self.order.retain(|stored| *stored != key);
        if self.entries.len() >= CAPACITY
            && !self.entries.contains_key(&key)
            && let Some(old) = self.order.pop_front()
        {
            self.entries.remove(&old);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }
}

type Tx<'a> = Transaction<'a, Postgres>;

const LOCK_TASK: &str = "
    SELECT t.lease_token::text AS lease, t.data->'_agent_run_identity'->>'request_run_id' AS run,
      (t.deleted_at IS NULL AND t.status NOT IN ('SUCCESS', 'ERROR')
        AND (t.lease_expires_at IS NULL OR t.lease_expires_at > clock_timestamp())) AS active
    FROM public.tasks t WHERE t.id = $1::text::uuid FOR SHARE";

const LOCK_ATTEMPT: &str = "
    SELECT a.id::text AS id, a.data->'live_activity' AS snapshot
    FROM public.task_attempts a
    WHERE a.task_id = $1::text::uuid AND a.lease_token = $2::text::uuid
      AND ($3::text IS NULL OR a.id = $3::text::uuid)
      AND a.status = 'CLAIMED' AND a.finished_at IS NULL
      AND a.data->'agent_run'->>'request_run_id' = $4
    FOR NO KEY UPDATE";

const STORE: &str = "
    UPDATE public.task_attempts a SET data =
      (CASE WHEN jsonb_typeof(a.data) = 'object' THEN a.data ELSE '{}'::jsonb END)
      || jsonb_build_object('live_activity', $3::text::jsonb)
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND a.task_id = t.id AND a.id = $2::text::uuid
      AND (t.lease_expires_at IS NULL OR t.lease_expires_at > clock_timestamp())
    RETURNING true";

enum Scope {
    Stale,
    Transient,
    Durable {
        id: String,
        previous: Option<Box<Snapshot>>,
    },
}

async fn load(tx: &mut Tx<'_>, key: &Key) -> Result<Scope, Error> {
    let task = query(LOCK_TASK)
        .bind(&key.task_id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(task) = task else {
        return Ok(if key.attempt_id.is_none() {
            Scope::Transient
        } else {
            Scope::Stale
        });
    };
    let active: bool = task.try_get("active")?;
    let run: Option<&str> = task.try_get("run")?;
    if !active || run.is_some_and(|run| run != key.run_id) {
        return Ok(Scope::Stale);
    }
    let Some(lease) = task.try_get::<Option<&str>, _>("lease")? else {
        return Ok(if key.attempt_id.is_none() {
            Scope::Transient
        } else {
            Scope::Stale
        });
    };
    let attempt = query(LOCK_ATTEMPT)
        .bind(&key.task_id)
        .bind(lease)
        .bind(key.attempt_id.as_deref())
        .bind(&key.run_id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(attempt) = attempt else {
        return Ok(Scope::Stale);
    };
    let previous = attempt
        .try_get::<Option<Value>, _>("snapshot")?
        .filter(|value| value["run_id"] == key.run_id)
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| Error::Protocol("Invalid stored Task activity snapshot.".into()))?;
    Ok(Scope::Durable {
        id: attempt.try_get("id")?,
        previous,
    })
}

fn project(progress: &mut Progress, event: &mut Event, frame: &Frame) -> Result<(), &'static str> {
    if let Some(mut terminal) = event.result.take() {
        terminal.bound();
        progress.result = terminal;
    } else if let Some(mut message) = event.message.take() {
        sanitize_jsonb(&mut message);
        progress.result.add(message)?;
    }
    progress.sequence = event.sequence;
    progress.observed = frame.observed;
    progress.terminal = event.kind.terminal();
    Ok(())
}

fn rejected(state: &str) -> Value {
    json!({"state": state, "activity": false})
}

async fn handle(
    pg: &mut PgConnection,
    cache: &mut Cache,
    mut event: Event,
    frame: Frame,
) -> Result<Value, Error> {
    if (event.kind == Kind::Message) != event.message.is_some()
        || event.kind.terminal() != event.result.is_some()
        || !frame.tick.is_finite()
    {
        return Ok(rejected("invalid"));
    }
    let mut previous = cache.entries.remove(&event.key);
    // Keep the LRU queue consistent even when a stale event evicts its view.
    cache.order.retain(|stored| *stored != event.key);
    if let Some(progress) = &previous
        && (progress.terminal || event.sequence <= progress.sequence)
    {
        cache.put(event.key, previous.take().expect("checked progress"));
        return Ok(rejected("ignored"));
    }
    let periodic = previous
        .as_ref()
        .is_some_and(|p| frame.tick - p.tick >= CHECKPOINT_INTERVAL);
    let barrier = event.message.as_ref().is_some_and(|message| {
        message["stream_complete"] == true
            || (message["type"] == "tool" && message["tool_name"] != "thinking")
    });
    let persist = previous.is_none()
        || event.kind.terminal()
        || barrier
        || (frame.observed
            && (periodic || previous.as_ref().is_some_and(|progress| !progress.observed)));
    if !persist
        && !periodic
        && let Some(mut previous) = previous.take()
    {
        let projected = project(&mut previous, &mut event, &frame);
        cache.put(event.key, previous);
        return Ok(if projected.is_ok() {
            rejected("buffered")
        } else {
            rejected("invalid")
        });
    }

    let mut tx = pg.begin().await?;
    let scope = load(&mut tx, &event.key).await?;
    let (attempt, durable) = match scope {
        Scope::Stale => {
            tx.rollback().await?;
            return Ok(rejected("ignored"));
        }
        Scope::Transient => (None, None),
        Scope::Durable { id, previous } => (Some(id), previous),
    };
    if durable
        .as_ref()
        .is_some_and(|last| last.terminal || last.sequence >= event.sequence)
    {
        tx.rollback().await?;
        return Ok(rejected("ignored"));
    }
    let durable_sequence = durable.as_ref().map(|last| last.sequence);
    // Another writer may already have committed a newer baseline. Do not
    // replay buffered text whose overlap with that baseline is unknown.
    let mut progress = previous
        .filter(|p| p.durable_sequence == durable_sequence && p.actual_attempt == attempt)
        .unwrap_or_else(|| {
            let mut result = durable.map_or_else(ResultView::empty, |last| last.result);
            result.bound();
            Progress {
                result,
                sequence: 0,
                durable_sequence,
                actual_attempt: attempt.clone(),
                tick: frame.tick,
                observed: frame.observed,
                terminal: false,
            }
        });
    if project(&mut progress, &mut event, &frame).is_err() {
        tx.rollback().await?;
        return Ok(rejected("invalid"));
    }
    if !persist {
        // Even with no UI observer, only the current run may extend the
        // watchdog. This check is throttled and does not write progress.
        tx.rollback().await?;
        progress.tick = frame.tick;
        cache.put(event.key, progress);
        return Ok(
            json!({"state": "buffered", "activity": attempt.is_some() && event.kind == Kind::Message}),
        );
    }
    let at = DateTime::<Utc>::from(SystemTime::now());
    let mut snapshot = serde_json::to_value(Snapshot {
        run_id: event.key.run_id.clone(),
        attempt_id: attempt.clone(),
        sequence: progress.sequence,
        result: progress.result.clone(),
        last_activity_at: at,
        terminal: progress.terminal,
    })
    .map_err(|_| Error::Protocol("Invalid Task activity projection.".into()))?;
    sanitize_jsonb(&mut snapshot);
    let mut activity = false;
    if let Some(attempt) = &attempt {
        let saved = query_scalar::<_, bool>(STORE)
            .bind(&event.key.task_id)
            .bind(attempt)
            .bind(snapshot.to_string())
            .fetch_optional(&mut *tx)
            .await?;
        if saved.is_none() {
            tx.rollback().await?;
            return Ok(rejected("ignored"));
        }
        activity = event.kind == Kind::Message;
        progress.durable_sequence = Some(progress.sequence);
    }
    tx.commit().await?;
    progress.tick = frame.tick;
    // Durable terminal state survives eviction or restart. Keep a bounded
    // tombstone for terminal events of taskless/unleased local observers too.
    if !progress.terminal || attempt.is_none() {
        if progress.terminal {
            progress.result = ResultView::empty();
        }
        cache.put(event.key, progress);
    }
    Ok(json!({"state": "snapshot", "activity": activity, "snapshot": snapshot}))
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let config: Startup = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Task activity configuration")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start Task activity runtime")?;
    let mut pg = match runtime.block_on(config.database.connect_for_write("galaris-task-live")) {
        Ok(pg) => pg,
        Err(message) => {
            send(output, json!({"kind": "error", "message": message}))?;
            return Ok(());
        }
    };
    let mut cache = Cache::default();
    send(output, json!({"kind": "ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read Task activity input")?
        .is_empty()
    {
        let frame: Frame =
            serde_json::from_value(receive(input)?).map_err(|_| "invalid Task activity frame")?;
        if frame.size > MAX_BODY_BYTES {
            return Err("Task activity exceeds frame size bound".into());
        }
        let mut bytes = Vec::new();
        Read::take(&mut *input, frame.size as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "could not read Task activity event")?;
        if bytes.len() != frame.size {
            return Err("short Task activity event".into());
        }
        let event: Event =
            serde_json::from_slice(&bytes).map_err(|_| "invalid Task activity event")?;
        drop(bytes);
        match runtime.block_on(handle(&mut pg, &mut cache, event, frame)) {
            Ok(value) => send(output, json!({"kind": "settled", "outcome": value}))?,
            Err(error) => {
                send(
                    output,
                    json!({"kind": "error", "message": config.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}
