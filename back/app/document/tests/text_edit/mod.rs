use std::{net::SocketAddr, sync::Arc, time::Duration};

use reqwest::Client;
use serde_json::Value;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::{app::document::agent_library::tests::user, core::user::lock_account_sharing};

use super::*;

async fn reply(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, expected, "{text}");
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_document_editor_publishes_canonical_rich_text_and_preserves_history_on_revocation()
 {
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
    let (owner, owner_token) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (member, member_token) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let password = "Synthetic document owner+42";
    let email: String = sqlx::query_scalar(
        "UPDATE public.users SET hashed_password=$2 WHERE id=$1 RETURNING email",
    )
    .bind(owner)
    .bind(bcrypt::hash(password, 4).unwrap())
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let base = format!("{origin}/api/documents");
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption =
        crate::core::crypto::Encryption::from_master_key(Some(&master), false).unwrap();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(Arc::new(encryption)),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        let router = crate::app::document::routes()
            .merge(crate::core::authorize::identity_routes())
            .with_state(state);
        axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap()
    });
    crate::core::tls::install_default();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let login = reply(
        client.post(format!("{origin}/api/auth/login-json"))
            .json(&json!({"email":email,"password":password})),
        StatusCode::OK,
    ).await;
    let session = login["access_token"].as_str().unwrap();
    let create = |token: &str, title: &str| {
        reply(
            client.post(&base).bearer_auth(token).json(&json!({
                "title":title,"owner_kind":"user","owner_id":owner,"document_format":"text"
            })),
            StatusCode::CREATED,
        )
    };
    // Two writers in the same web session must each get a durable private
    // document. Reopen through the owner's independent API token.
    let (first, second) = tokio::join!(
        create(session, "Synthetic first draft"),
        create(session, "Synthetic second draft"),
    );
    assert_ne!(first["id"], second["id"]);
    for (created, title) in [(first, "Synthetic first draft"), (second, "Synthetic second draft")] {
        let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
        let opened = reply(
            client.get(format!("{base}/{id}")).bearer_auth(&owner_token),
            StatusCode::OK,
        ).await;
        assert_eq!(opened["item"]["title"], title);
        assert_eq!(opened["item"]["owner_user_id"], owner);
    }
    let initial = create(&owner_token, "Synthetic rich text").await;
    let id = Uuid::parse_str(initial["id"].as_str().unwrap()).unwrap();
    let path = format!("{base}/{id}");
    let attachment = Uuid::new_v4();
    let media = format!("document://{id}/attachments/{attachment}");
    let entry = json!({"id":attachment,"name":"Synthetic diagram.svg","media_type":"image/svg+xml","size_bytes":100,"created_at":"2024-01-01T10:00:00Z"});
    let share: Uuid = sqlx::query_scalar(
        "UPDATE public.documents SET metadata=$2 WHERE id=$1 RETURNING share_id",
    )
    .bind(id)
    .bind(json!({"document_attachments":[entry], "editor_fixture":"preserve this server value"}))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.document_attachments(id,document_id) VALUES($1,$2)")
        .bind(attachment)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id,can_write) VALUES(gen_random_uuid(),$1,$2,true)")
        .bind(share).bind(member).execute(&pool).await.unwrap();

    let patch = |token: &str, body: Value| {
        client
            .patch(&path)
            .bearer_auth(token)
            .header("X-Editorial-Profile-Version", "1")
            .json(&body)
    };
    let update = |revision, lock_version, body: &str| {
        json!({
            "expected_revision":revision,"expected_lock_version":lock_version,
            "media_type":"text/html","payload":{"text":body}
        })
    };
    reply(
        patch(&member_token, json!({"metadata":{"editor_fixture":"unversioned"}})),
        StatusCode::CONFLICT,
    )
    .await;
    let bad = reply(
        patch(&member_token, update(1, 1, "<p><b>x</p>")),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(
        bad["detail"],
        "HTML must contain complete, correctly nested blocks."
    );
    let bogus = format!(
        "<p><img src=\"document://{}/attachments/{attachment}\"></p>",
        Uuid::new_v4()
    );
    let denied = reply(
        patch(&member_token, update(1, 1, &bogus)),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(denied["detail"], attachments::FORBIDDEN);
    let app = r#"<pre><code class="language-galaris-app">{"id":"synthetic","title":"Synthetic app"}</code></pre>"#;
    let duplicate_apps = format!("{app}{app}");
    let duplicate = reply(
        patch(&member_token, update(1, 1, &duplicate_apps)),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(
        duplicate["detail"],
        "Application identifiers must be unique within a document."
    );
    let head: (i32, i32, String) =
        sqlx::query_as("SELECT revision,lock_version,content FROM public.documents WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(head, (1, 1, String::new()));

    let rich = format!(
        "<section id='example'><form><input required><button>OK</button></form><style>section {{ color: teal }}</style><p><B>Été</B></p><img src='{media}' alt='Diagramme'></section>{app}"
    );
    let mut changes = update(1, 1, &rich);
    changes["title"] = json!("Edited text");
    changes["keywords"] = json!(["Essai", "ESSAI"]);
    let saved = reply(patch(&member_token, changes), StatusCode::OK).await;
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["lock_version"], 2);
    assert_eq!(saved["title"], "Edited text");
    assert_eq!(saved["keywords"], json!(["Essai"]));
    assert_eq!(saved["metadata"]["content_images"], json!([media]));
    assert_eq!(saved["metadata"]["document_attachments"], json!([]));
    assert_eq!(
        saved["metadata"]["retained_document_attachments"][0]["id"],
        attachment.to_string()
    );
    assert_eq!(
        saved["metadata"]["editor_fixture"],
        "preserve this server value"
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT active FROM public.document_attachments WHERE id=$1"
        )
        .bind(attachment)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    let opened = reply(client.get(&path).bearer_auth(&owner_token), StatusCode::OK).await;
    let canonical = opened["item"]["payload"]["text"].as_str().unwrap();
    assert!(
        canonical.contains("<strong>Été</strong>")
            && canonical.contains("<form>")
            && canonical.contains("<style>section { color: teal }</style>")
            && canonical.contains(&media)
    );
    assert!(canonical.contains("<img alt=\"Diagramme\" src="));
    let old = client
        .get(format!("{path}/source?revision=1"))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(old.status(), StatusCode::OK);
    assert_eq!(old.text().await.unwrap(), "");
    let staged: Value = sqlx::query_scalar("SELECT payload FROM public.document_automation_jobs WHERE idempotency_key='document_revision:' || $1::uuid")
        .bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(staged["revision"], 2);
    assert_eq!(staged["author_user_id"], member);
    // Recover a future revision after restart without another edit.
    sqlx::query("UPDATE public.document_automation_jobs SET available_at=clock_timestamp()+interval '1 second'
        WHERE idempotency_key='document_revision:' || $1::uuid")
        .bind(id).execute(&pool).await.unwrap();
    let stop = CancellationToken::new();
    let worker = crate::app::document::data_lifecycle::serve(pool.clone(), stop.clone());
    let sealed = async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.document_revisions WHERE document_id=$1 AND revision=2)"
        ).bind(id).fetch_one(&pool).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop.cancel();
    };
    tokio::time::timeout(Duration::from_secs(8), async { tokio::join!(worker, sealed); }).await.unwrap();
    let sealed: (String, Value) = sqlx::query_as("SELECT content,metadata FROM public.document_revisions WHERE document_id=$1 AND revision=2")
        .bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(sealed.0, canonical);
    assert_eq!(
        sealed.1["retained_document_attachments"][0]["id"],
        attachment.to_string()
    );

    let (left, right) = tokio::join!(
        patch(&owner_token, update(2, 2, "<p>First concurrent edit</p>")).send(),
        patch(&owner_token, update(2, 2, "<p>Second concurrent edit</p>")).send(),
    );
    let statuses = [left.unwrap().status(), right.unwrap().status()];
    assert!(statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::CONFLICT));
    let stable = reply(client.get(&path).bearer_auth(&owner_token), StatusCode::OK).await;
    assert_eq!(stable["item"]["revision"], 3);
    assert_eq!(stable["item"]["metadata"]["content_images"], json!([]));
    assert_eq!(
        stable["item"]["metadata"]["retained_document_attachments"][0]["id"],
        attachment.to_string()
    );
    let old = client
        .get(format!("{path}/source?revision=2"))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(old.status(), StatusCode::OK);
    assert_eq!(old.text().await.unwrap(), canonical);

    let mut revoker = pool.begin().await.unwrap();
    lock_account_sharing(&mut revoker).await.unwrap();
    let pending = patch(
        &member_token,
        update(3, 3, "<p>Prepared before the grant is revoked</p>"),
    );
    let pending = tokio::spawn(async move { pending.send().await.unwrap() });
    // The request has passed its early authorization and reached publication,
    // where it must wait behind the same transaction lock used by Share.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_locks WHERE locktype='advisory' AND classid=1195656264 AND objid=0 AND NOT granted)")
                .fetch_one(&pool).await.unwrap();
            if waiting { break; }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }).await.unwrap();
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1 AND user_id=$2")
        .bind(share)
        .bind(member)
        .execute(&mut *revoker)
        .await
        .unwrap();
    revoker.commit().await.unwrap();
    assert_eq!(pending.await.unwrap().status(), StatusCode::FORBIDDEN);
    let reloaded = reply(client.get(&path).bearer_auth(&owner_token), StatusCode::OK).await;
    assert_eq!(reloaded, stable);

    let restore = |token:&str, expected:i32| client
        .post(format!("{path}/content-revisions/2/restore"))
        .bearer_auth(token)
        .json(&json!({"expected_revision": expected}));
    reply(restore(&member_token, 3), StatusCode::NOT_FOUND).await;
    reply(restore(&owner_token, 2), StatusCode::CONFLICT).await;
    let restored = reply(restore(&owner_token, 3), StatusCode::OK).await;
    assert_eq!(restored["revision"], 4);
    assert_eq!(restored["title"], stable["item"]["title"]);
    assert_eq!(restored["keywords"], stable["item"]["keywords"]);
    let reopened = reply(client.get(&path).bearer_auth(&owner_token), StatusCode::OK).await;
    assert_eq!(reopened["item"]["payload"]["text"], canonical);
    assert_eq!(reply(restore(&owner_token, 4), StatusCode::OK).await, restored);
    server.abort();
}
