//! Storage comparison for a standalone inference, below the provider and HTTP
//! layers. The baseline uses the unbatched SQL journal. External Chat has its
//! own coalescer and requires a separate end-to-end measurement.
//! Opt in with `make tests ARGS=app::orchestration::execution::benchmark`.
//! To measure process peak RSS per case, run the test binary in four fresh
//! processes with GALARIS_BENCH_CASE set to sql-10, run-10, sql-10000 or run-10000.
#![cfg(target_os = "linux")]

use std::{
    error::Error,
    io::Write,
    time::{Duration, Instant},
};

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

#[path = "benchmark/worker_stream.rs"]
mod worker_stream;

use crate::app::{
    inference::contracts::{AIMessage, AIResult, InferenceRequest},
    inference::store::{
        CallAccounting, CallAdmission, EventData, ExecutionControl, InferenceAuthority,
        InferenceState, InferenceStore, Lease, files, stream,
    },
};

type Check<T> = Result<T, Box<dyn Error>>;

#[tokio::test]
#[ignore = "comparative benchmark on disposable PostgreSQL after DbAdmin"]
async fn compare_run_journals() -> Check<()> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await?;
    assert_eq!(name, "rust_test");
    let tag = Uuid::new_v4().simple().to_string();
    let (user, provider, model): (i32, i32, i32) = sqlx::query_as(
        "WITH owner AS (
            INSERT INTO users(email,hashed_password,is_active)
            VALUES ($1,'synthetic',TRUE) RETURNING id
         ), provider AS (
            INSERT INTO llm_providers(name,base_url,max_concurrent_calls)
            VALUES ($2,'http://fixture.invalid',1) RETURNING id
         ), model AS (
            INSERT INTO llms(llm_provider_id,code,llm_name,label)
            SELECT id,$3,'test-model','Synthetic stream' FROM provider RETURNING id
         ) SELECT owner.id,provider.id,model.id FROM owner,provider,model",
    )
    .bind(format!("stream-{tag}@example.invalid"))
    .bind(format!("Synthetic stream {tag}"))
    .bind(format!("stream-{tag}"))
    .fetch_one(&pool)
    .await?;

    // Fixed-width UTF-8 lines make loss, duplication and reordering observable.
    let answer: String = (0..10_000)
        .map(|i| format!("Synthetic output {i:04} — fixture\n"))
        .collect();
    let source = Fixture {
        pool,
        user,
        provider,
        model,
    };
    let selected = std::env::var("GALARIS_BENCH_CASE").ok();
    let mut cases = 0;
    for parts in [10, 10_000] {
        for on_disk in [false, true] {
            let journal = if on_disk { "run" } else { "sql" };
            if selected
                .as_ref()
                .is_some_and(|s| s != &format!("{journal}-{parts}"))
            {
                continue;
            }
            let run = source.start(on_disk).await?;
            run.compare(&source.pool, &answer, parts).await?;
            cases += 1;
        }
    }
    assert_eq!(cases, if selected.is_some() { 1 } else { 4 });
    Ok(())
}

struct Fixture {
    pool: PgPool,
    user: i32,
    provider: i32,
    model: i32,
}

impl Fixture {
    async fn start(&self, on_disk: bool) -> Check<Run> {
        let id = Uuid::new_v4();
        let store = InferenceStore::new(self.pool.clone());
        let authority = InferenceAuthority {
            requester_user_id: Some(self.user),
            ..Default::default()
        };
        let mut input = json!({
            "run_id": id, "llm_id": self.model, "origin": {"kind":"standalone"},
            "purpose":"inference.synthetic", "prompt":"Return the synthetic sample.",
            "system_prompt":"", "history":[], "output":{"kind":"text"}
        });
        if on_disk {
            input["execution"] = json!({"level":"llm_call","format":"plain"});
            let mut tx = self.pool.begin().await?;
            store
                .create_execution_in(&mut tx, id, &input, &authority, false, None)
                .await?;
            tx.commit().await?;
        } else {
            store.create(id, &input, &authority, false).await?;
        }
        let request: InferenceRequest = serde_json::from_value(input)?;
        let lease = store.claim(id).await?.expect("queued").lease;
        let admission = CallAdmission {
            llm_id: self.model,
            provider_id: self.provider,
            priority: 1,
            provider_name: "Synthetic stream",
            provider_code: None,
            model: "test-model",
            run_id: id,
            work_id: None,
            work_attempt_id: None,
            conversation_round_id: None,
            deep_session_id: None,
            deep_submission_id: None,
            agent_id: None,
            purpose: &request.purpose,
            codex: None,
        };
        let call = store.start_call(&lease, &admission).await?;
        Ok(Run {
            store,
            lease,
            call,
            on_disk,
            request,
        })
    }
}

struct Run {
    store: InferenceStore,
    lease: Lease,
    call: Uuid,
    on_disk: bool,
    request: InferenceRequest,
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct Footprint {
    versions: Vec<String>,
    events: i64,
    bytes: i64,
}

impl Run {
    // Scope the measurements to this run, independent of global statistics,
    // unrelated transactions and the timing of the statistics collector.
    async fn footprint(&self, pool: &PgPool) -> Check<Footprint> {
        Ok(sqlx::query_as(
            "SELECT ARRAY[i.xmin::text, a.xmin::text, c.xmin::text] AS versions,
                    e.events, pg_column_size(i)+pg_column_size(a)+pg_column_size(c)+e.bytes
                    + (SELECT coalesce(sum(pg_column_size(s)),0) FROM llm_execution_states s
                       WHERE s.inference_id=i.id) AS bytes
             FROM llm_calls c
             JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id
             JOIN llm_inferences i ON i.id=a.inference_id
             CROSS JOIN LATERAL (
                SELECT count(*) AS events,coalesce(sum(pg_column_size(row_event)),0) AS bytes
                FROM llm_call_events row_event WHERE call_id=c.id
             ) e WHERE c.id=$1",
        )
        .bind(self.call)
        .fetch_one(pool)
        .await?)
    }

    async fn catch_up(&self, mut cursor: u64, text: &mut String, target: usize) -> Check<u64> {
        let Lease {
            inference_id: run,
            attempt_id: attempt,
            ..
        } = self.lease;
        while text.len() < target {
            let previous = cursor;
            if self.on_disk {
                for frame in stream::read(run, attempt, cursor).await? {
                    assert_eq!(frame.call, self.call);
                    assert_eq!(frame.sequence, cursor + 1);
                    cursor = frame.sequence;
                    text.push_str(&frame.message.content);
                }
            } else {
                let page = self
                    .store
                    .read_events(run, attempt, cursor.try_into()?, 256)
                    .await?;
                for event in page.events {
                    let EventData::Message { call_id, message } = event.data else {
                        panic!("premature terminal event")
                    };
                    assert_eq!(call_id, self.call);
                    cursor = event.sequence.try_into()?;
                    text.push_str(message["content"].as_str().expect("text delta"));
                }
            }
            assert!(cursor > previous, "committed text missing after cursor");
        }
        assert_eq!(text.len(), target);
        Ok(cursor)
    }

    async fn compare(&self, pool: &PgPool, answer: &str, parts: usize) -> Check<()> {
        let Lease {
            inference_id: run,
            attempt_id: attempt,
            ..
        } = self.lease;
        let before = self.footprint(pool).await?;
        let mut written = String::new();
        let mut cursor = 0;
        let mut first = None;
        let mut peak_cache = 0;
        let mut samples = Vec::new();
        let width = answer.len() / parts;
        let started = Instant::now();
        let mut heartbeat = started;
        let mut writer = if self.on_disk {
            Some(stream::Writer::open(run, attempt, self.call).await?)
        } else {
            None
        };
        // Ten equal bursts at 40 ms intervals. Lag includes any writer backlog.
        for burst in 0..10 {
            let release = started + Duration::from_millis(40 * burst as u64);
            if release > Instant::now() {
                tokio::time::sleep_until(release.into()).await;
            }
            let end = (burst + 1) * parts / 10;
            for index in burst * parts / 10..end {
                let part = &answer[index * width..(index + 1) * width];
                let message = AIMessage::text(part.to_owned(), "answer");
                if let Some(writer) = &mut writer {
                    writer.push(&message).await?;
                } else {
                    // Legacy per-fragment transactions may outlive one lease.
                    if heartbeat.elapsed() >= Duration::from_secs(10) {
                        assert_eq!(
                            self.store.heartbeat(&self.lease).await?,
                            ExecutionControl::Running
                        );
                        heartbeat = Instant::now();
                    }
                    self.store
                        .append_message(&self.lease, self.call, &message)
                        .await?;
                }
                if index == 0 {
                    cursor = self.catch_up(0, &mut written, width).await?;
                    first = Some((cursor, started.elapsed()));
                }
            }
            if let Some(writer) = &mut writer {
                writer.flush().await?;
                peak_cache = peak_cache.max(stream::cache_size(run, attempt).1);
            }
            cursor = self.catch_up(cursor, &mut written, end * width).await?;
            samples.push(release.elapsed());
        }
        assert!(written == answer, "live reconstruction differed");
        let after = self.footprint(pool).await?;
        if self.on_disk {
            assert_eq!(before, after, "streaming updated SQL state");
            assert!(peak_cache > 0 && peak_cache < answer.len());
        } else {
            assert_eq!(after.events - before.events, parts as i64);
        }
        drop(writer);
        let (first_cursor, first_text) = first.unwrap();
        written.truncate(width);
        let reconnect = Instant::now();
        let last = self
            .catch_up(first_cursor, &mut written, answer.len())
            .await?;
        let replay = reconnect.elapsed();
        assert_eq!(last, cursor);
        assert!(written == answer, "cursor replay differed");

        let mut result = AIResult::new(&self.request);
        result.result = written;
        let state = self
            .store
            .settle_call(
                &self.lease,
                self.call,
                &result,
                CallAccounting::default(),
                false,
            )
            .await?;
        assert_eq!(state, InferenceState::Completed);
        let final_run = self.store.read(run).await?;
        assert!(final_run.attempts[0].result.as_ref().unwrap()["result"] == answer);
        let settled = self.footprint(pool).await?;
        let mut file_bytes = 0_u64;
        if self.on_disk {
            let directory = files::directory(run)?;
            for entry in std::fs::read_dir(directory.path())? {
                file_bytes += entry?.metadata()?.len();
            }
            assert!(file_bytes >= answer.len() as u64);
        }
        samples.sort_unstable();
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
        let process_peak_kib = std::fs::read_to_string("/proc/self/status")?
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|value| value.split_ascii_whitespace().next())
            .ok_or("missing Linux resident peak")?
            .parse::<u64>()?;
        writeln!(
            std::io::stdout().lock(),
            "journal={} parts={parts} text_bytes={} stream_sql_event_rows={} \
             settled_pg_column_bytes={} run_file_bytes={file_bytes} sampled_cache_text_bytes={peak_cache} \
             first_text_us={} p95_burst_us={} replay_us={} process_peak_kib={process_peak_kib}",
            if self.on_disk { "run" } else { "sql" },
            answer.len(),
            after.events - before.events,
            settled.bytes,
            first_text.as_micros(),
            p95.as_micros(),
            replay.as_micros(),
        )?;
        Ok(())
    }
}
