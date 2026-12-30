#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a synthetic file store"]
async fn postgres_process_run_delete_preserves_ancestry_and_retires_only_owned_aliases() {
    use std::{fs, sync::Arc, time::Duration};

    use serde_json::Value;
    use sqlx::{PgPool, postgres::PgListener};
    use tokio_util::sync::CancellationToken;

    use crate::{
        app::process::{
            run_router::tests::seed_run,
            sharing_router::tests::{token, user},
        },
        core::params::{self, crypto::Encryption},
    };

    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let marker = Uuid::new_v4();
    let owner = user(&pool, &format!("delete-owner-{marker}"), true).await;
    let admin = user(&pool, &format!("delete-admin-{marker}"), false).await;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $1,$2,id,'Synthetic','Process' FROM title RETURNING id",
    ).bind(format!("delete-{marker}")).bind(owner.0).fetch_one(&pool).await.unwrap();
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(id,label,ai,cost,agent_id) VALUES($1,'Synthetic',false,0,$2)",
    )
    .bind(work)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    let (_, external) = seed_run(&pool, agent, work, false).await;
    let (_, native) = seed_run(&pool, agent, work, true).await;
    let root = storage::configured_file_root()
        .unwrap()
        .join(format!("delete-{marker}"));
    fs::create_dir_all(&root).unwrap();
    let store: Uuid = sqlx::query_scalar(
        "INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk')
         ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    fs::write(root.join(".store-uuid"), store.to_string()).unwrap();
    let retired = Uuid::new_v4();
    let shared = Uuid::new_v4();
    for file in [retired, shared] {
        let key = storage::file_key(file);
        let path = root.join(&key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, []).unwrap();
        sqlx::query(
            "WITH stored AS (
                INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
                VALUES($1,'Fixture','text/plain',0,encode(sha256(''::bytea),'hex'),'disk',$2)
                RETURNING id
             )
             INSERT INTO public.file_aliases(id,file_id,uri) SELECT gen_random_uuid(),id,$3 FROM stored",
        ).bind(file).bind(key).bind(format!("galaris://processes/runs/{native}/attachments/{file}"))
            .execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO public.file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
        .bind(shared)
        .bind(format!("document://{marker}/attachments/{shared}"))
        .execute(&pool)
        .await
        .unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let app = with_root(Some(root.clone())).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/processes/runs",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let remove = |id: Uuid, account| {
        client
            .delete(format!("{base}/{id}"))
            .bearer_auth(token(account, &key))
            .send()
    };
    let grant = |role: i32| {
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='PROCESS_ADMIN'",
        )
        .bind(role)
        .execute(&pool)
    };
    grant(admin.1).await.unwrap();
    assert_eq!(
        remove(native, &owner).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        remove(external, &admin).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    grant(owner.1).await.unwrap();
    for status in ["queued", "running", "waiting", "unknown", "cancelling"] {
        sqlx::query("UPDATE public.process_runs SET status=$2 WHERE id=$1")
            .bind(external)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            remove(external, &owner).await.unwrap().status(),
            StatusCode::CONFLICT
        );
    }
    sqlx::query("UPDATE public.process_runs SET status='cancelled',parent_run_id=$2 WHERE id=$1")
        .bind(external)
        .bind(native)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        remove(external, &owner).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        remove(native, &admin).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE public.process_runs SET parent_run_id=NULL WHERE id=$1")
        .bind(external)
        .execute(&pool)
        .await
        .unwrap();

    // A dependent receipt prevents deletion after provisional retirement.
    // The failed request must roll back both the aliases and the tombstone.
    sqlx::query(
        "WITH occurrence AS (
            INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence)
            VALUES($1,$2,'synthetic','call') RETURNING id
         )
         INSERT INTO public.process_node_attempts(id,node_run_id,number,child_run_id)
         SELECT gen_random_uuid(),id,1,$3 FROM occurrence",
    )
    .bind(marker)
    .bind(external)
    .bind(native)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        remove(native, &admin).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.file_aliases a JOIN public.files f ON f.id=a.file_id
         WHERE f.id=ANY($1) AND f.deleted_at IS NULL",
        )
        .bind(vec![retired, shared])
        .fetch_one(&pool)
        .await
        .unwrap(),
        3
    );
    sqlx::query("DELETE FROM public.process_node_runs WHERE id=$1")
        .bind(marker)
        .execute(&pool)
        .await
        .unwrap();
    let mut notices = PgListener::connect_with(&pool).await.unwrap();
    notices.listen(websocket::CHANNEL).await.unwrap();
    let (a, b) = tokio::join!(remove(native, &admin), remove(native, &owner));
    let mut statuses = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [204, 404]);
    let notice = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let raw = notices.recv().await.unwrap();
            let notice: Value = serde_json::from_str(raw.payload()).unwrap();
            if notice["data"]["id"] == json!(native) {
                break notice;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(notice["name"], "process_run.delete");
    assert_eq!(
        notice["data"],
        json!({"id":native,"launcher_agent_id":agent})
    );
    assert_eq!(
        remove(external, &owner).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT NOT EXISTS(SELECT FROM public.process_run_events WHERE run_id=ANY($1))
           AND EXISTS(SELECT FROM public.files WHERE id=$2 AND deleted_at IS NOT NULL AND purged_at IS NULL)
           AND EXISTS(SELECT FROM public.files WHERE id=$3 AND deleted_at IS NULL)
           AND (SELECT count(*) FROM public.file_aliases WHERE file_id=ANY($4))=1",
    ).bind(vec![native,external]).bind(retired).bind(shared).bind(vec![retired,shared])
        .fetch_one(&pool).await.unwrap());
    assert!(root.join(storage::file_key(retired)).is_file());
    server.abort();
    fs::remove_dir_all(root).unwrap();
}
