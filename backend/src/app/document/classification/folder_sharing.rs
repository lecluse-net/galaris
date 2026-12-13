//! Replace the owner's rules for a personal folder without republishing received documents.

use super::*;
use crate::app::document::manager_projection::replace_folder_intent;
use crate::app::{
    agent::share_directory::directory,
    share::{Kind, Policy, State as SharingState, Update, UpdateError},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/tags/{tag_id}/sharing", put(replace))
}

async fn replace(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Update>, JsonRejection>,
) -> Result<Json<SharingState>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let Json(update) = body.map_err(|_| invalid("Invalid sharing request"))?;
    if update.expected_lock_version < 1 || update.grants.iter().any(|grant| grant.id < 1) {
        return Err(invalid("Invalid sharing request"));
    }

    let mut tx = tree_write(&state, &actor, &headers).await?;
    let user = actor.user.id;
    let (share, version): (Uuid, i32) = sqlx::query_as(
        "SELECT t.share_id,t.lock_version FROM public.document_tags t
         JOIN public.share_configs s ON s.id=t.share_id AND s.resource_kind='document'
         WHERE t.id=$1 AND t.user_id=$2 AND t.deleted_at IS NULL AND s.deleted_at IS NULL
         FOR UPDATE OF t,s",
    )
    .bind(id)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| not_found(&headers))?;
    if version != update.expected_lock_version || version == i32::MAX {
        return Err(conflict());
    }

    let owner = Some((Kind::User, user));
    let candidates = directory(&mut tx).await?;
    let policy = Policy::read(&mut tx, share, "document")
        .await?
        .ok_or_else(|| not_found(&headers))?;
    let current = policy.state(&candidates, owner, true, version);
    replace_folder_intent(&mut tx, id, user, &current, update)
        .await
        .map_err(update_error)?;
    // Effective projection may already have advanced this version. Even a
    // replacement masked by an ancestor consumes the edited folder's version.
    let version = sqlx::query_scalar(
        "UPDATE public.document_tags SET lock_version=greatest(lock_version,$2::integer+1),
                updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1 RETURNING lock_version",
    )
    .bind(id)
    .bind(version)
    .bind(user)
    .fetch_one(&mut *tx)
    .await?;
    let policy = Policy::read(&mut tx, share, "document")
        .await?
        .ok_or_else(|| not_found(&headers))?;
    let response = policy.state(&candidates, owner, true, version);
    websocket::notify(&mut tx, "document.invalidate", None, json!({})).await?;
    tx.commit().await?;
    Ok(Json(response))
}

fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Folder not found.",
                "Dossier introuvable.",
                "未找到文件夹。",
            ],
        ),
    )
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Folder sharing changed; reload and retry",
    )
}

fn update_error(error: UpdateError) -> ApiError {
    match error {
        UpdateError::NotManager => {
            ApiError::new(StatusCode::FORBIDDEN, "Only the owner can manage sharing")
        }
        UpdateError::Conflict => conflict(),
        UpdateError::UnknownRecipient => {
            ApiError::new(StatusCode::NOT_FOUND, "Collaborator not found")
        }
        UpdateError::Invalid(message) => invalid(message),
        UpdateError::Database(cause) => cause.into(),
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_folder_sharing_http_invalidates_and_revokes_inherited_access() {
    use crate::app::document::agent_library::tests::{document, user};
    use serde_json::Value;
    use sqlx::{PgPool, postgres::PgListener};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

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
    let mut tx = pool.begin().await.unwrap();
    let (owner, token) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (reader, recipient) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (child, share) = document(&mut tx, Some(owner), None, "data", &[]).await;
    let tag = Uuid::new_v4();
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'document') RETURNING id
         ), folder AS (
            INSERT INTO public.document_tags(id,share_id,share_kind,user_id,name)
            SELECT $1,id,'document',$2,'Synthetic folder' FROM config RETURNING id
         )
         INSERT INTO public.document_tag_assignments(id,tag_id,document_id)
         SELECT gen_random_uuid(),id,$3 FROM folder",
    )
    .bind(tag)
    .bind(owner)
    .bind(child)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/documents", listener.local_addr().unwrap());
    let app = crate::app::document::coexist_routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let put = |caller: &str, version: i32, grants: Value| {
        client
            .put(format!("{base}/tags/{tag}/sharing"))
            .bearer_auth(caller)
            .json(&json!({"expected_lock_version":version,"level":"private","grants":grants}))
            .send()
    };
    let get = || {
        client
            .get(format!("{base}/{child}/sharing"))
            .bearer_auth(&recipient)
            .send()
    };
    let mut notices = PgListener::connect_with(&pool).await.unwrap();
    notices.listen(websocket::CHANNEL).await.unwrap();
    assert_eq!(get().await.unwrap().status(), StatusCode::NOT_FOUND);
    let response = put(
        &token,
        1,
        json!([{"kind":"user","id":reader,"can_write":true}]),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json::<Value>()
    .await
    .unwrap();
    assert_eq!(response["lock_version"], 2);
    assert_eq!(get().await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        put(&recipient, 2, json!([])).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        put(&token, 1, json!([])).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        put(&token, 2, json!([])).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(get().await.unwrap().status(), StatusCode::NOT_FOUND);
    let persisted: (bool, i32) = sqlx::query_as(
        "SELECT EXISTS(SELECT FROM public.share_effective_access WHERE share_id=$1 AND user_id=$2),
         revision FROM public.documents WHERE id=$3",
    )
    .bind(share)
    .bind(reader)
    .bind(child)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(persisted, (false, 1));
    // The Python coexistence relay accepts a content-free, unscoped invalidation.
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut count = 0;
        while count < 2 {
            let notice = notices.recv().await.unwrap();
            let event: Value = serde_json::from_str(notice.payload()).unwrap();
            if event["name"] == "document.invalidate" {
                assert_eq!(
                    event,
                    json!({"name":"document.invalidate","room":null,"data":{}})
                );
                count += 1;
            }
        }
    })
    .await
    .unwrap();
    server.abort();
}
