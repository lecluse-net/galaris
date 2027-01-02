use std::io::Cursor;

use axum::{Router, http::StatusCode};
use reqwest::Client;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::{app::document, core::http::AppState};

pub(crate) fn routes() -> Router<AppState> {
    document::routes()
}

pub(crate) async fn receive(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

pub(crate) async fn exercise_document_format(
    pool: &PgPool,
    client: &Client,
    base: &str,
    editor: &str,
    drawing: &str,
    withdraw: impl Future<Output = ()>,
) {
    let owner: i32 =
        sqlx::query_scalar("SELECT user_id FROM public.user_tokens WHERE token_hash=$1")
            .bind(hex::encode(Sha256::digest(editor.as_bytes())))
            .fetch_one(pool)
            .await
            .unwrap();
    let documents = format!("{}/documents", base.trim_end_matches("/plugins"));
    let formats = async || {
        receive(
            client
                .get(format!("{documents}/formats"))
                .bearer_auth(editor),
            StatusCode::OK,
        )
        .await
    };
    assert!(
        formats()
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["code"] == drawing)
    );
    let created = receive(client.post(&documents).bearer_auth(editor).json(&json!({
        "owner_kind":"user","owner_id":owner,"title":"Synthetic drawing","document_format":drawing
    })), StatusCode::CREATED).await;
    let url = format!("{documents}/{}", created["id"].as_str().unwrap());
    let mut image = Cursor::new(Vec::new());
    image::RgbaImage::new(12, 12)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    use base64::{Engine, engine::general_purpose::STANDARD};
    let edit = |bytes: &[u8]| {
        client
            .patch(&url)
            .bearer_auth(editor)
            .header("x-editorial-profile-version", "1")
            .json(&json!({"expected_revision":1,"payload":{"base64":STANDARD.encode(bytes)}}))
    };
    receive(edit(b"invalid"), StatusCode::UNPROCESSABLE_ENTITY).await;
    let projections = async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.memory_automation_jobs
             WHERE kind='document_projection' AND payload->>'identity'=$1",
        )
        .bind(created["id"].as_str().unwrap())
        .fetch_one(pool)
        .await
        .unwrap()
    };
    let before_edit = projections().await;
    assert_eq!(
        receive(edit(image.get_ref()), StatusCode::OK).await["revision"],
        2
    );
    let per_revision = projections().await - before_edit;
    assert!(per_revision > 0);
    receive(edit(image.get_ref()), StatusCode::CONFLICT).await;
    for update in [
        json!({"title":"Unversioned change"}),
        json!({"keywords":["unversioned"],"expected_revision":2}),
        json!({"expected_revision":2,"title":"Combined change",
               "payload":{"base64":STANDARD.encode(image.get_ref())}}),
    ] {
        receive(
            client.patch(&url).bearer_auth(editor)
                .header("x-editorial-profile-version", "1").json(&update),
            StatusCode::CONFLICT,
        ).await;
    }
    receive(
        client.patch(&url).bearer_auth(editor).json(&json!({"title":"Synthetic drawing"})),
        StatusCode::OK,
    ).await;
    let rename = || {
        client.patch(&url).bearer_auth(editor).json(
            &json!({"expected_lock_version":2,"title":"Updated drawing","keywords":["drawing"]}),
        )
    };
    let renamed = receive(rename(), StatusCode::OK).await;
    assert_eq!(renamed["revision"], 2);
    assert_eq!(renamed["title"], "Updated drawing");
    receive(rename(), StatusCode::CONFLICT).await;
    let restore = |revision: i32, expected: i32| {
        client
            .post(format!("{url}/content-revisions/{revision}/restore"))
            .bearer_auth(editor)
            .json(&json!({"expected_revision":expected}))
    };
    let before_restore = projections().await;
    assert_eq!(
        receive(restore(1, 2), StatusCode::OK).await["content_hash"],
        created["content_hash"]
    );
    assert_eq!(projections().await - before_restore, per_revision);
    assert_eq!(receive(restore(2, 3), StatusCode::OK).await["revision"], 4);
    withdraw.await;
    receive(restore(1, 4), StatusCode::CONFLICT).await;
    assert!(
        !formats()
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["code"] == drawing)
    );
    let source = client
        .get(format!("{url}/source"))
        .bearer_auth(editor)
        .send()
        .await
        .unwrap();
    assert_eq!(source.status(), StatusCode::OK);
    assert_eq!(
        source.bytes().await.unwrap().as_ref(),
        image.get_ref().as_slice()
    );
}
