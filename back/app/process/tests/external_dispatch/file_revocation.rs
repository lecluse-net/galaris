use std::{fs, time::Duration};

use super::*;
use crate::{app::process::journey_ports::managed, core::storage};

pub(super) async fn verify(
    state: &AppState,
    provider: &Provider,
    agent: i32,
    workflow: &str,
    base: &str,
    token: &str,
) {
    let pool = &state.pool;
    let root = storage::configured_file_root().expect("disposable managed store root");
    fs::create_dir_all(&root).unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *tx).await.unwrap();
    let store: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let marker = root.join(".store-uuid");
    if !marker.try_exists().unwrap() {
        fs::write(&marker, store.to_string()).unwrap();
    }
    assert_eq!(
        fs::read_to_string(marker).unwrap().trim(),
        store.to_string()
    );
    let file = Uuid::new_v4();
    let uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: file,
            agent_id: agent,
            name: "report.txt",
            media_type: "text/plain",
            content: b"Synthetic report".to_vec(),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let app_host = base.strip_suffix("/api/processes").unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let discoveries = provider.discoveries.load(Ordering::SeqCst);
    let starts = provider.starts.load(Ordering::SeqCst);
    for failure in ["expired", "revoked"] {
        let response = client.post(format!("{base}/runs")).bearer_auth(token)
            .json(&json!({"workflow_id":workflow,"agent_id":agent,"idempotency_key":format!("files-{failure}"),
                "input":{"count":1},"files":[{"uri":uri,"description":"Private report"}]}))
            .send().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
        let run = Uuid::parse_str(response["run_id"].as_str().unwrap()).unwrap();
        let job: i32 = sqlx::query_scalar("SELECT id FROM process_start_jobs WHERE run_id=$1")
            .bind(run)
            .fetch_one(pool)
            .await
            .unwrap();
        if failure == "expired" {
            sqlx::query(
                "UPDATE process_runs SET launch_snapshot=jsonb_set(launch_snapshot,
                '{files,0,expires_at}',to_jsonb(now()-interval '1 minute')) WHERE id=$1",
            )
            .bind(run)
            .execute(pool)
            .await
            .unwrap();
            assert!(dispatch(state, app_host, job).await.unwrap());
            assert_eq!(provider.discoveries.load(Ordering::SeqCst), discoveries);
        } else {
            // The first authorization succeeds. Revoke the grant after n8n
            // received workflow discovery but before it returns the webhook.
            provider.pause.store(true, Ordering::SeqCst);
            let revoke = async {
                tokio::time::timeout(Duration::from_secs(3), provider.paused.notified())
                    .await
                    .unwrap();
                sqlx::query("DELETE FROM file_owners WHERE file_id=$1")
                    .bind(file)
                    .execute(pool)
                    .await
                    .unwrap();
                provider.release.notify_one();
            };
            let (started, ()) = tokio::join!(dispatch(state, app_host, job), revoke);
            assert!(started.unwrap());
            assert_eq!(provider.discoveries.load(Ordering::SeqCst), discoveries + 1);
        }
        assert_eq!(provider.starts.load(Ordering::SeqCst), starts);
        assert_eq!(
            outcome(pool, run).await,
            ("error".into(), "failed".into(), 1)
        );
        let retry = client
            .post(format!("{base}/runs/{run}/retry"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        if failure == "expired" {
            assert_eq!(retry.status(), StatusCode::ACCEPTED);
            let receipt = retry.json::<Value>().await.unwrap();
            let new = Uuid::parse_str(receipt["run_id"].as_str().unwrap()).unwrap();
            let renewed: bool = sqlx::query_scalar(
                "SELECT n.launch_snapshot#>>'{files,0,id}'<>s.launch_snapshot#>>'{files,0,id}'
                    AND n.launch_snapshot#>>'{files,0,uri}'=$3
                    AND n.launch_snapshot#>>'{files,0,description}'='Private report'
                    AND (n.launch_snapshot#>>'{files,0,expires_at}')::timestamptz>now()
                 FROM process_runs n,process_runs s WHERE n.id=$1 AND s.id=$2",
            )
            .bind(new)
            .bind(run)
            .bind(&uri)
            .fetch_one(pool)
            .await
            .unwrap();
            assert!(renewed);
            sqlx::query("DELETE FROM process_runs WHERE id=$1")
                .bind(new)
                .execute(pool)
                .await
                .unwrap();
        } else {
            assert_eq!(retry.status(), StatusCode::UNPROCESSABLE_ENTITY);
        }
        sqlx::query("DELETE FROM process_runs WHERE id=$1")
            .bind(run)
            .execute(pool)
            .await
            .unwrap();
    }
}
