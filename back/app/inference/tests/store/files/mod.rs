use std::{
    fs,
    os::unix::fs::{MetadataExt, symlink},
    time::{Duration, SystemTime},
};

use super::*;
use crate::{
    app::{inference::contracts::AIMessage, inference::store::stream},
    core::{database, settings::Settings},
};

pub(crate) fn cleanup_test_run(run: Uuid) {
    let parent = disk::root().unwrap();
    let path = disk::descriptor(&parent).join(run.to_string());
    if path.exists() {
        fs::remove_dir_all(path).unwrap();
    }
}

#[tokio::test]
async fn immutable_retries_preserve_only_the_referenced_payload() {
    let run = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let input = json!({"prompt":"Synthetic input","retries":0});
    let changed = json!({"prompt":"Another input"});
    let (a, b) = tokio::join!(write_input(run, &input), write_input(run, &changed));
    let (winner, accepted) = match (a, b) {
        (Ok(reference), Err(StoreError::Conflict(_))) => (reference, &input),
        (Err(StoreError::Conflict(_)), Ok(reference)) => (reference, &changed),
        _ => panic!("Concurrent inputs must have exactly one winner"),
    };
    assert_eq!(write_input(run, accepted).await.unwrap(), winner);
    assert_eq!(read_input(run, &winner).await.unwrap(), *accepted);
    assert!(read_input(Uuid::new_v4(), &winner).await.is_err());
    let uncommitted = write_result(run, attempt, &json!("staged")).await.unwrap();
    let result = json!({"answer":"Synthetic result"});
    let mut reference = write_result(run, attempt, &result).await.unwrap();
    assert_ne!(uncommitted, reference);
    reference["cost"] = json!(1);
    assert_eq!(read_result(run, attempt, &reference).await.unwrap(), result);
    assert!(read_result(run, Uuid::new_v4(), &reference).await.is_err());
    let blob = write_blob(run, &result).await.unwrap();
    assert_eq!(read_blob(run, &blob).await.unwrap(), result);
    assert!(
        read_blob(run, &json!({"run_file":"../input.json"}))
            .await
            .is_err()
    );
    {
        let dir = RunDir::existing(run).unwrap();
        let name = Payload::Result(attempt)
            .name(digest(&reference).unwrap())
            .unwrap();
        let path = dir.path().join(name);
        assert_eq!(fs::metadata(dir.path()).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        fs::write(&path, br#"{"answer":"Altered"}"#).unwrap();
    }
    assert!(read_result(run, attempt, &reference).await.is_err());
    assert!(write_result(run, attempt, &result).await.is_err());
    cleanup_test_run(run);
}

#[tokio::test]
async fn links_are_rejected_but_large_runs_can_use_available_space() {
    let run = Uuid::new_v4();
    let blob = write_blob(run, &json!("intact")).await.unwrap();
    let name = Payload::Blob.name(digest(&blob).unwrap()).unwrap();
    for hard in [false, true] {
        {
            let dir = RunDir::existing(run).unwrap();
            let path = dir.path().join("input.json");
            if hard {
                fs::hard_link(dir.path().join(&name), path).unwrap();
            } else {
                symlink(&name, path).unwrap();
            }
        }
        assert!(read_input(run, &blob).await.is_err());
        assert!(write_input(run, &json!("replacement")).await.is_err());
        fs::remove_file(RunDir::existing(run).unwrap().path().join("input.json")).unwrap();
    }
    {
        let dir = RunDir::existing(run).unwrap();
        assert!(dir.open("../input.json", false).is_err());
        assert!(dir.open("input.json", true).is_err());
        let file = dir.open("synthetic.idx", true).unwrap().unwrap();
        file.set_len(128 * 1024 * 1024).unwrap();
        dir.reserve(1).unwrap();
        assert!(dir.reserve(u64::MAX).is_err());
    }
    let large = Value::String("x".repeat(32 * 1024 * 1024 + 1));
    let input = write_input(run, &large).await.unwrap();
    assert_eq!(read_input(run, &input).await.unwrap(), large);
    assert_eq!(read_blob(run, &blob).await.unwrap(), "intact");
    cleanup_test_run(run);
}

const CALL: &str =
    "INSERT INTO llm_calls(id,inference_attempt_id,provider_name,requested_model,effective_model,
     status,stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,
     usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
     reasoning_tokens,created_at,started_at,completed_at,duration,updated_at)
     VALUES($1,$2,'fixture','sample','sample','completed',true,'[]','','','','','[]',
     $3,1,1,2,0,0,0,now(),now(),now(),1,now())";

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_retention_waits_for_the_linked_detached_gateway() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let (run, agent_run, attempt) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (call, sibling) = (Uuid::new_v4(), Uuid::new_v4());
    let mut tx = pool.begin().await.unwrap();
    lock_admission(&mut tx, run).await.unwrap();
    let mut input = write_input(run, &json!({"prompt":"input"})).await.unwrap();
    input["execution"] = json!({"level":"agent_run"});
    input["run_id"] = json!(agent_run);
    let result = write_result(run, attempt, &json!({
        "prompt":"input","metadata":{"inference_id":run,"attempt_id":attempt},"result":"visible"
    })).await.unwrap();
    sqlx::query(
        "INSERT INTO llm_inferences(id,request,authority,status,generation,event_sequence,created_at)
         VALUES($1,$2,$3,'completed',1,1,now())",
    ).bind(run).bind(&input).bind(json!({"manual_driver":true})).execute(&mut *tx).await.unwrap();
    sqlx::query(
        "INSERT INTO llm_inference_attempts(id,inference_id,number,status,completed_at,final_sequence,result)
         VALUES($1,$2,1,'completed',now()-interval '9 days',1,$3)",
    ).bind(attempt).bind(run).bind(&result).execute(&mut *tx).await.unwrap();
    for (id, parent) in [(call, attempt), (sibling, Uuid::new_v4())] {
        sqlx::query(CALL).bind(id).bind(None::<Uuid>).bind(json!({})).execute(&mut *tx).await.unwrap();
        sqlx::query("UPDATE llm_calls SET agent_run_id=$2 WHERE id=$1")
            .bind(id).bind(agent_run).execute(&mut *tx).await.unwrap();
        sqlx::query(
            "INSERT INTO llm_call_events(id,call_id,sequence,payload,created_at) VALUES($1,$2,1,$3,now())",
        ).bind(Uuid::new_v4()).bind(id).bind(json!({
            "kind":"request","request":{"gateway_attempt":parent,"run_file":input["run_file"]}
        })).execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    for expired in [false, true] {
        if expired {
            sqlx::query("UPDATE llm_calls SET usage=$2 WHERE id=$1")
                .bind(call).bind(json!({"trace_retention":"expired"})).execute(&pool).await.unwrap();
        }
        retention::prune_one(&pool, run, chrono::Utc::now()).await.unwrap();
        let marked: bool = sqlx::query_scalar(
            "SELECT result ? 'stream_expired' FROM llm_inference_attempts WHERE id=$1",
        ).bind(attempt).fetch_one(&pool).await.unwrap();
        assert_eq!(marked, expired);
    }
    sqlx::query("DELETE FROM llm_calls WHERE id IN ($1,$2)")
        .bind(call).bind(sibling).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM llm_inference_attempts WHERE id=$1")
        .bind(attempt).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM llm_inferences WHERE id=$1")
        .bind(run).execute(&pool).await.unwrap();
    cleanup_test_run(run);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_retention_protects_admission_and_preserves_a_confirmed_result() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let orphan = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    lock_admission(&mut tx, orphan).await.unwrap();
    let pending = write_input(orphan, &json!("staged")).await.unwrap();
    File::open(RunDir::existing(orphan).unwrap().path())
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(2 * 86400))
        .unwrap();
    assert_eq!(
        retention::prune_one(&pool, orphan, chrono::Utc::now())
            .await
            .unwrap(),
        0
    );
    assert!(read_input(orphan, &pending).await.is_ok());
    tx.rollback().await.unwrap();
    assert_eq!(
        retention::prune_one(&pool, orphan, chrono::Utc::now())
            .await
            .unwrap(),
        1
    );
    assert!(read_input(orphan, &pending).await.is_err());

    let run = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    lock_admission(&mut tx, run).await.unwrap();
    let mut input = write_input(run, &json!("new input")).await.unwrap();
    input["execution"] = json!({"level":"llm_call"});
    sqlx::query(
        "INSERT INTO llm_inferences(id, request, status, generation, event_sequence, created_at)
         VALUES($1,$2,'interrupted',1,2,clock_timestamp())",
    )
    .bind(run)
    .bind(&input)
    .execute(&mut *tx)
    .await
    .unwrap();
    let previous = [
        (Uuid::new_v4(), Uuid::new_v4(), "interrupted", 1),
        (Uuid::new_v4(), Uuid::new_v4(), "paused", 2),
    ];
    for (prior, producer, state, number) in previous {
        let mut writer = stream::Writer::open(run, prior, producer).await.unwrap();
        writer
            .push(&AIMessage::text("visible".into(), "response"))
            .await
            .unwrap();
        // A hold froze the first frame while the second was syncing.
        writer
            .push(&AIMessage::text("fenced".into(), "response"))
            .await
            .unwrap();
        writer.flush().await.unwrap();
        drop(writer);
        let staged = write_result(run, prior, &json!({
            "prompt":"new input","metadata":{"inference_id":run,"attempt_id":prior},"result":"visible"
        })).await.unwrap();
        sqlx::query(
            "INSERT INTO llm_inference_attempts(id,inference_id,number,status,completed_at,final_sequence,result)
             VALUES($1,$2,$3,$4,clock_timestamp()-interval '9 days',2,$5)",
        ).bind(prior).bind(run).bind(number).bind(state).bind(staged).execute(&mut *tx).await.unwrap();
        sqlx::query(CALL)
            .bind(producer)
            .bind(prior)
            .bind(json!({"trace_retention":"expired"}))
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("UPDATE llm_inferences SET generation=$2,status=$3 WHERE id=$1")
            .bind(run)
            .bind(number)
            .bind(state)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        retention::prune_one(&pool, run, chrono::Utc::now())
            .await
            .unwrap();
        assert_eq!(stream::read(run, prior, 0).await.unwrap().len(), 2);
        tx = pool.begin().await.unwrap();
    }
    let call = Uuid::new_v4();
    let mut writer = stream::Writer::open(run, attempt, call).await.unwrap();
    writer
        .push(&AIMessage::text("answer".into(), "response"))
        .await
        .unwrap();
    writer.flush().await.unwrap();
    drop(writer);
    let abandoned = write_result(run, attempt, &json!("abandoned"))
        .await
        .unwrap();
    let body = write_blob(run, &json!({"result":"answer","structured_output":null}))
        .await
        .unwrap();
    let result = json!({
        "prompt":"new input","metadata":{"inference_id":run,"attempt_id":attempt},"content_ref":body
    });
    let confirmed = write_result(run, attempt, &result).await.unwrap();
    sqlx::query("UPDATE llm_inferences SET status='completed',generation=3 WHERE id=$1")
        .bind(run)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO llm_inference_attempts(id, inference_id, number, status, completed_at, final_sequence, result)
         VALUES($1,$2,3,'completed',clock_timestamp()-interval '8 days',2,$3)",
    ).bind(attempt).bind(run).bind(&confirmed).execute(&mut *tx).await.unwrap();
    sqlx::query(CALL)
        .bind(call)
        .bind(attempt)
        .bind(json!({}))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    // A terminal inference can still have an unresolved downstream consumer.
    retention::prune_one(&pool, run, chrono::Utc::now())
        .await
        .unwrap();
    assert_eq!(stream::read(run, attempt, 0).await.unwrap().len(), 1);
    assert_eq!(stream::read(run, previous[0].0, 0).await.unwrap().len(), 2);
    sqlx::query(
        "UPDATE llm_calls SET usage=jsonb_build_object('trace_retention','expired') WHERE id=$1",
    )
    .bind(call)
    .execute(&pool)
    .await
    .unwrap();
    // A surviving manifest is insufficient if its answer blob is absent.
    let filename = Payload::Blob.name(digest(&body).unwrap()).unwrap();
    {
        let dir = RunDir::existing(run).unwrap();
        fs::rename(dir.path().join(&filename), dir.path().join("missing")).unwrap();
    }
    assert!(
        retention::prune_one(&pool, run, chrono::Utc::now())
            .await
            .is_err()
    );
    assert_eq!(stream::read(run, attempt, 0).await.unwrap().len(), 1);
    assert_eq!(stream::read(run, previous[0].0, 0).await.unwrap().len(), 2);
    {
        let dir = RunDir::existing(run).unwrap();
        fs::rename(dir.path().join("missing"), dir.path().join(&filename)).unwrap();
    }
    for _ in 0..2 {
        retention::prune_one(&pool, run, chrono::Utc::now())
            .await
            .unwrap();
        assert!(matches!(
            stream::read(run, attempt, 0).await,
            Err(StoreError::Conflict("cursor_expired"))
        ));
        assert!(stream::read(run, attempt, 1).await.unwrap().is_empty());
        let stored: Value =
            sqlx::query_scalar("SELECT result FROM llm_inference_attempts WHERE id=$1")
                .bind(attempt)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(stored["stream_expired"], true);
        assert_eq!(stored["stream_counts"][call.to_string()], 1);
        for (prior, producer, _, _) in previous {
            assert!(matches!(
                stream::read(run, prior, 0).await,
                Err(StoreError::Conflict("cursor_expired"))
            ));
            let marker: Value =
                sqlx::query_scalar("SELECT result FROM llm_inference_attempts WHERE id=$1")
                    .bind(prior)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(marker["stream_expired"], true);
            assert_eq!(marker["stream_counts"][producer.to_string()], 1);
        }
        let hydrated = super::super::hydrate_result(run, attempt, stored)
            .await
            .unwrap();
        assert_eq!(hydrated["result"], "answer");
        assert!(read_result(run, attempt, &abandoned).await.is_err());
        assert_eq!(read_input(run, &input).await.unwrap(), "new input");
    }
    sqlx::query("DELETE FROM llm_calls WHERE inference_attempt_id IN (SELECT id FROM llm_inference_attempts WHERE inference_id=$1)")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM llm_inference_attempts WHERE inference_id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM llm_inferences WHERE id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    cleanup_test_run(run);
}
