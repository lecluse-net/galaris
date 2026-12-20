use std::io::Write;

use super::super::files::{cleanup_test_run, directory};
use super::*;

struct TestRun(Uuid, Uuid);

impl TestRun {
    fn new() -> Self {
        let run = Self(Uuid::new_v4(), Uuid::new_v4());
        drop(directory(run.0).unwrap());
        run
    }

    async fn writer(&self, call: Uuid) -> Writer {
        Writer::open(self.0, self.1, call).await.unwrap()
    }

    async fn tail(&self, after: u64) -> Vec<Frame> {
        read(self.0, self.1, after).await.unwrap()
    }
}

#[tokio::test]
async fn empty_attempts_allow_reads_but_missing_admission_or_indexed_data_fails_closed() {
    let run = TestRun::new();
    assert!(run.tail(0).await.is_empty());
    {
        let dir = directory(run.0).unwrap();
        dir.open(&format!("{}.idx", run.1), true).unwrap().unwrap();
    }
    assert_eq!(highwater(run.0, run.1).await.unwrap(), 0);
    let mut writer = run.writer(Uuid::new_v4()).await;
    writer
        .push(&AIMessage::text("answer".into(), "block"))
        .await
        .unwrap();
    drop(writer);
    {
        let dir = directory(run.0).unwrap();
        std::fs::remove_file(dir.path().join(format!("{}.ndjson", run.1))).unwrap();
    }
    assert!(read(run.0, run.1, 0).await.is_err());
    assert!(highwater(run.0, run.1).await.is_err());
    cleanup_test_run(run.0);
    assert!(Writer::open(run.0, run.1, Uuid::new_v4()).await.is_err());
}

impl Drop for TestRun {
    fn drop(&mut self) {
        cleanup_test_run(self.0);
    }
}

#[tokio::test]
async fn public_text_is_batched_before_sequence_assignment_and_survives_cold_reads() {
    let answer = "🍃".repeat(10_000);
    for parts in [10, 10_000] {
        let run = TestRun::new();
        let call = Uuid::new_v4();
        let mut reader = subscribe(run.0, run.1);
        let mut writer = run.writer(call).await;
        writer
            .push(&AIMessage::thinking("private".into(), "reason"))
            .await
            .unwrap();
        assert_eq!(highwater(run.0, run.1).await.unwrap(), 0);
        let part = AIMessage::text("🍃".repeat(10_000 / parts), "private-provider-id");
        writer.push(&part).await.unwrap();
        assert_eq!(*reader.borrow_and_update(), 1);
        let first = run.tail(0).await;
        assert_eq!(first[0].message.content, part.content);
        for _ in 1..parts {
            writer.push(&part).await.unwrap();
        }
        assert!(writer.pending());
        assert!(run.tail(1).await.is_empty());
        assert!(caught_up(run.0, run.1, 1));
        let mut control = controls(run.0, run.1);
        let mut committed = super::super::Changes::new(run.0);
        let mut close = AIMessage::text(answer.clone(), "private-provider-id");
        close.stream_mode = StreamMode::Snapshot;
        close.stream_complete = Some(true);
        writer.push(&close).await.unwrap();
        assert!(!caught_up(run.0, run.1, 1));
        let mut second = reader.clone();
        tokio::time::timeout(Duration::from_millis(750),
            wait_for_change(&mut second, &mut control, &mut committed)).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), reader.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*reader.borrow_and_update(), 2);
        assert_eq!(cache_size(run.0, run.1), (2, answer.len()));
        assert!(writer.push(&close).await.is_err());
        let live = run.tail(0).await;
        drop(writer);
        assert_eq!(cache_size(run.0, run.1), (0, 0));
        let replay = run.tail(0).await;
        assert_eq!(live.len(), replay.len());
        for (frame, persisted) in live.iter().zip(replay) {
            assert_eq!(frame.sequence, persisted.sequence);
            assert_eq!(frame.call, persisted.call);
            assert_eq!(frame.message, persisted.message);
        }
        let remaining = run.tail(1).await;
        assert_eq!(remaining.len(), 1);
        let last = &remaining[0];
        assert_eq!(last.call, call);
        assert_eq!(last.sequence, 2);
        assert_eq!(last.message.stream_mode, StreamMode::Delta);
        assert_eq!(last.message.stream_complete, Some(true));
        assert_eq!(
            first[0].message.content.clone() + &last.message.content,
            answer
        );
        assert!(run.tail(2).await.is_empty());
        let dir = directory(run.0).unwrap();
        let log = std::fs::read_to_string(dir.path().join(format!("{}.ndjson", run.1))).unwrap();
        assert!(!log.contains("private"));
        assert_eq!(log.matches('🍃').count(), 10_000);
    }
}

#[tokio::test]
async fn independent_readers_can_fall_behind_the_window_and_join_the_live_tail() {
    let run = TestRun::new();
    let mut writer = run.writer(Uuid::new_v4()).await;
    let expected = "abc🍃".repeat(PAGE);
    writer
        .push(&AIMessage::text(expected.clone(), "answer"))
        .await
        .unwrap();
    writer.flush().await.unwrap();
    let count = highwater(run.0, run.1).await.unwrap();
    assert!(cache_size(run.0, run.1).1 <= PAGE);
    let read_all = || async {
        let mut after = 0;
        let mut output = String::new();
        while after < count {
            let page = run.tail(after).await;
            assert!(!page.is_empty());
            for frame in page {
                assert_eq!(frame.sequence, after + 1);
                after = frame.sequence;
                output.push_str(&frame.message.content);
            }
        }
        assert_eq!(output, expected);
    };
    tokio::join!(read_all(), read_all());
    let mut replacement = AIMessage::text("replacement".into(), "answer");
    replacement.stream_mode = StreamMode::Snapshot;
    replacement.stream_complete = Some(true);
    writer.push(&replacement).await.unwrap();
    let (a, b) = tokio::join!(run.tail(count), run.tail(count));
    for frames in [a, b] {
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].message.stream_mode, StreamMode::Snapshot);
        assert_eq!(frames[0].message.content, "replacement");
    }
}

#[tokio::test]
async fn revoked_owners_cannot_publish_or_overwrite_the_next_attempt() {
    for expire in [false, true] {
        let run = TestRun::new();
        let mut old = run.writer(Uuid::new_v4()).await;
        assert!(matches!(
            Writer::open(run.0, run.1, Uuid::new_v4()).await,
            Err(StoreError::LostLease)
        ));
        old.push(&AIMessage::text("safe".into(), "answer"))
            .await
            .unwrap();
        old.push(&AIMessage::text("late".into(), "answer"))
            .await
            .unwrap();
        if expire {
            old.set_deadline(Instant::now());
            old.set_deadline(Instant::now() + LEASE_MARGIN);
        } else {
            fence(run.0, run.1);
        }
        let attempt = Uuid::new_v4();
        let mut next = Writer::open(run.0, attempt, Uuid::new_v4()).await.unwrap();
        next.push(&AIMessage::text("replacement".into(), "answer"))
            .await
            .unwrap();
        assert!(matches!(old.flush().await, Err(StoreError::LostLease)));
        drop((old, next));
        assert!(run.tail(1).await.is_empty());
        let frames = read(run.0, attempt, 0).await.unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].message.content, "replacement");
    }
}

#[tokio::test]
async fn an_uncommitted_suffix_is_hidden_and_an_indexed_corruption_fails_closed() {
    let run = TestRun::new();
    let mut first = run.writer(Uuid::new_v4()).await;
    first
        .push(&AIMessage::text("first".into(), "answer"))
        .await
        .unwrap();
    drop(first);
    {
        let dir = directory(run.0).unwrap();
        for suffix in ["ndjson", "idx"] {
            let mut file = dir
                .open(&format!("{}.{suffix}", run.1), true)
                .unwrap()
                .unwrap();
            file.write_all(b"torn").unwrap();
        }
    }
    assert!(run.tail(1).await.is_empty());
    let second_call = Uuid::new_v4();
    let mut second = run.writer(second_call).await;
    second
        .push(&AIMessage::text("second".into(), "answer"))
        .await
        .unwrap();
    second.flush().await.unwrap();
    drop(second);
    let frames = run.tail(0).await;
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[1].message.content, "second");
    assert_eq!(frames[1].call, second_call);
    assert_ne!(frames[0].message.stream_id, frames[1].message.stream_id);
    {
        let dir = directory(run.0).unwrap();
        let path = dir.path().join(format!("{}.ndjson", run.1));
        let content = std::fs::read_to_string(&path)
            .unwrap()
            .replace("second", "broken");
        std::fs::write(path, content).unwrap();
    }
    assert!(read(run.0, run.1, 1).await.is_err());
    assert!(highwater(run.0, run.1).await.is_err());
}

#[tokio::test]
async fn purge_is_repeatable_and_keeps_the_snapshot_resume_point() {
    let run = TestRun::new();
    let mut writer = run.writer(Uuid::new_v4()).await;
    writer
        .push(&AIMessage::text("answer".into(), "answer"))
        .await
        .unwrap();
    for _ in 0..2 {
        purge(&directory(run.0).unwrap(), run.0, run.1).unwrap();
        assert_eq!(highwater(run.0, run.1).await.unwrap(), 1);
        assert_eq!(cache_size(run.0, run.1), (0, 0));
        assert!(matches!(
            read(run.0, run.1, 0).await,
            Err(StoreError::Conflict("cursor_expired"))
        ));
        assert!(run.tail(1).await.is_empty());
    }
    drop(writer);
    assert!(matches!(
        Writer::open(run.0, run.1, Uuid::new_v4()).await,
        Err(StoreError::LostLease)
    ));
}
