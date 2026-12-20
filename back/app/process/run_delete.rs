//! Administrative removal of an isolated terminal run. The database owns
//! dependent records; Storage owns alias retirement and later byte reclamation.
use std::path::PathBuf;

use axum::{
    Extension, Router,
    extract::{Path, State, rejection::PathRejection},
    http::{HeaderMap, StatusCode},
    routing::delete,
};
use serde_json::json;
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState, localized},
    storage,
    user::Actor,
    websocket,
};

#[derive(Clone)]
struct Root(Option<PathBuf>);

pub(super) fn routes() -> Router<AppState> {
    with_root(storage::configured_file_root())
}

fn with_root(root: Option<PathBuf>) -> Router<AppState> {
    Router::new()
        .route("/api/processes/runs/{id}", delete(remove))
        .layer(Extension(Root(root)))
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(Root(root)): Extension<Root>,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let Path(id) = path.map_err(|_| {
        ApiError::path_validation("run_id", "uuid_parsing", "Input should be a valid UUID")
    })?;
    let mut tx = state.pool.begin().await?;
    let (global, _) = super::run_access::Grants::pin(
        &mut tx, &actor, &headers, &["PROCESS_ADMIN"],
    )
    .await?
    .management();
    remove_terminal(&mut tx, id, actor.user.id, global, &headers, root).await?;
    crate::core::events::Fact::ProcessRunDeleted.commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}

type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

async fn remove_terminal(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    global: bool,
    headers: &HeaderMap,
    root: Option<PathBuf>,
) -> Result<(), ApiError> {
    // PROCESS_ADMIN controls every live native definition. External runs
    // still require management of the launcher in the caller's active role.
    let (launcher, native, terminal, nested): (i32, bool, bool, bool) = sqlx::query_as(
        "SELECT r.launcher_agent_id,r.engine_code='galaris',
                r.status IN ('success','error','cancelled'), r.parent_run_id IS NOT NULL
         FROM public.process_runs r
         JOIN public.process_definitions d ON d.id=r.process_id
         JOIN public.agents a ON a.id=r.launcher_agent_id
         WHERE r.id=$1 AND r.deleted_at IS NULL
           AND CASE WHEN r.engine_code='galaris' THEN d.deleted_at IS NULL AND d.code IS NOT NULL
                    ELSE $2 OR (a.user_id=$3 AND a.deleted_at IS NULL) END
         FOR UPDATE OF r FOR SHARE OF d,a",
    )
    .bind(id)
    .bind(global)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Run not found.", "Exécution introuvable.", "未找到运行。"],
            ),
        )
    })?;
    if !terminal {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "An active run must finish or be cancelled before deletion.",
                    "Une exécution active doit se terminer ou être annulée avant sa suppression.",
                    "活动中的运行必须先结束或取消才能删除。",
                ],
            ),
        ));
    }
    // A child inserted before the parent lock may have just committed.
    // Recheck using a fresh snapshot after acquiring the FK exclusion lock.
    if nested || !isolated(tx, id, false).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "A run referenced by process ancestry must retain its durable history",
        ));
    }
    if native {
        #[cfg(target_os = "linux")]
        storage::retire_file_references(
            tx,
            &root.ok_or_else(ApiError::internal)?,
            &format!("galaris://processes/runs/{id}/attachments/"),
            Some(user),
        )
        .await
        .map_err(|error| match error {
            storage::PurgeError::Database(cause) => ApiError::from(cause),
            _ => ApiError::internal(),
        })?;
        #[cfg(not(target_os = "linux"))]
        {
            let _ = root;
            return Err(ApiError::internal());
        }
    }
    erase(tx, id, launcher).await.map_err(|error| {
        if error.as_database_error().is_some_and(|e| e.is_foreign_key_violation()) {
            ApiError::new(StatusCode::CONFLICT, "The run is still referenced")
        } else {
            ApiError::from(error)
        }
    })
}

/// Call only after locking the target. Delegated erasure additionally
/// requires any outstanding start job to have reached a terminal state.
pub(super) async fn isolated(
    tx: &mut Tx<'_>,
    id: Uuid,
    require_final_job: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM public.process_runs WHERE parent_run_id=$1 OR root_run_id=$1)
           AND (NOT $2 OR NOT EXISTS(SELECT FROM public.process_start_jobs
                WHERE run_id=$1 AND status NOT IN ('done','cancelled','failed')))",
    )
    .bind(id)
    .bind(require_final_job)
    .fetch_one(&mut **tx)
    .await
}

/// HTTP and MCP apply their respective authority and storage policy before
/// releasing the exact locked run and its notification together.
pub(super) async fn erase(
    tx: &mut Tx<'_>,
    id: Uuid,
    launcher: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM public.process_runs WHERE id=$1 AND launcher_agent_id=$2 RETURNING id")
        .bind(id)
        .bind(launcher)
        .fetch_one(&mut **tx)
        .await?;
    websocket::notify(
        tx,
        "process_run.delete",
        None,
        json!({"id":id,"launcher_agent_id":launcher}),
    )
    .await
}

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
    let _ = rustls::crypto::ring::default_provider().install_default();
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
