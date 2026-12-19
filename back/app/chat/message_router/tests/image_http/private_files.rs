use super::*;
use reqwest::multipart::{Form, Part};

pub(super) async fn exercise(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    url: &str,
    fixture: &draft_http::Fixture<'_>,
) {
    let owner = draft_http::browser(pool, fixture).await;
    let other = draft_http::browser(pool, fixture).await;
    let key = Uuid::new_v4();
    let target = format!("{url}/files/{key}");
    let upload = |token: &str, data: Vec<u8>| {
        let file = Part::bytes(data)
            .mime_str("image/png")
            .unwrap()
            .file_name("sample.png");
        client
            .post(&target)
            .bearer_auth(token)
            .multipart(Form::new().part("file", file))
            .send()
    };
    let remove = |token: &str| client.delete(&target).bearer_auth(token).send();
    assert_eq!(
        upload(&owner, b"<svg></svg>".to_vec())
            .await
            .unwrap()
            .status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, PNG).unwrap();
    let (a, b) = tokio::join!(upload(&owner, bytes.clone()), upload(&owner, bytes.clone()));
    let file = json!({"name":"sample.png","key":key,"mime":"image/png","size":bytes.len(),"uploaded":true});
    for response in [a, b] {
        let response = response.unwrap();
        let status = response.status();
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, file);
    }
    let stored = sqlx::query_scalar::<_, Uuid>("SELECT file_id FROM chat_draft_files WHERE id=$1")
        .bind(key)
        .fetch_one(pool)
        .await
        .unwrap();
    let path = crate::core::storage::configured_file_root()
        .unwrap()
        .join(crate::core::storage::file_key(stored));
    assert_eq!(tokio::fs::read(&path).await.unwrap(), bytes);
    assert_eq!(
        upload(&other, bytes).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        remove(&other).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let content = json!({"expected_revision":0,"mutation_key":Uuid::new_v4(),"content":{
        "client_message_id":fixture.client_id,"text":"Fixture","files":[file]
    }});
    assert_eq!(
        draft_http::request(client, url, &other, Some(&content))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let saved = draft_http::request(client, url, &owner, Some(&content)).await;
    assert_eq!(saved.0, StatusCode::OK, "{saved:?}");
    assert_eq!(remove(&owner).await.unwrap().status(), StatusCode::CONFLICT);
    let mut clear = json!({"expected_revision":0,"mutation_key":Uuid::new_v4(),"content":null});
    assert_eq!(
        draft_http::request(client, url, &owner, Some(&clear))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(draft_http::request(client, url, &owner, None).await, saved);
    clear["expected_revision"] = json!(1);
    assert_eq!(
        draft_http::request(client, url, &owner, Some(&clear))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        remove(&owner).await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert!(!path.exists());
    let purged = sqlx::query_scalar::<_, bool>(
        "SELECT deleted_at IS NOT NULL AND purged_at IS NOT NULL
           AND NOT EXISTS(SELECT FROM file_aliases WHERE file_id=$1)
           AND NOT EXISTS(SELECT FROM chat_draft_files WHERE file_id=$1) FROM files WHERE id=$1",
    )
    .bind(stored)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(purged);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Selection {
    Explicit,
    Snapshot,
    KeyOnly,
}

pub(super) async fn publish(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    url: &str,
    fixture: &draft_http::Fixture<'_>,
    provider: &Provider,
    selection: Selection,
) {
    let before = provider.seen.lock().unwrap().len();
    let explicit = selection != Selection::Snapshot;
    let owner = draft_http::browser(pool, fixture).await;
    let other = draft_http::browser(pool, fixture).await;
    let key = Uuid::new_v4();
    let client_id = Uuid::new_v4();
    let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, PNG).unwrap();
    let declared = if selection == Selection::Snapshot {
        "image/x-png"
    } else {
        "image/png"
    };
    let file = Part::bytes(bytes.clone())
        .mime_str(declared)
        .unwrap()
        .file_name("private.png");
    let file = client
        .post(format!("{url}/files/{key}"))
        .bearer_auth(&owner)
        .multipart(Form::new().part("file", file))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(file["mime"], "image/png");
    // The first browser adopts the cleared legacy draft from the preceding send.
    let previous = draft_http::request(client, url, &owner, None).await;
    let revision = if selection == Selection::Explicit { 2 } else { 0 };
    assert_eq!(
        previous,
        (StatusCode::OK, json!({"revision":revision,"content":null}))
    );
    let content = json!({"expected_revision":revision,"mutation_key":Uuid::new_v4(),"content":{
        "client_message_id":if explicit {Uuid::new_v4()} else {client_id},"text":QUESTION,"files":[file]
    }});
    let saved = draft_http::request(client, url, &owner, Some(&content)).await;
    assert_eq!(saved.0, StatusCode::OK, "{saved:?}");
    let mut payload = json!({"client_message_id":client_id,"draft_revision":revision+1,
        "draft_file_keys":[key],"text":QUESTION});
    if selection == Selection::KeyOnly {
        payload.as_object_mut().unwrap().remove("draft_revision");
    }
    if explicit {
        let denied = send(client, fixture.endpoint, Some(&other), &payload).await;
        assert_eq!(denied.0, StatusCode::CONFLICT, "{denied:?}");
        assert_eq!(denied.1["detail"]["code"], "draft_file_unavailable");
    } else {
        payload.as_object_mut().unwrap().remove("draft_file_keys");
    }
    assert_eq!(draft_http::request(client, url, &owner, None).await, saved);
    let response = send(client, fixture.endpoint, Some(&owner), &payload).await;
    assert_eq!(response.0, StatusCode::CREATED, "{response:?}");
    assert_eq!(
        send(client, fixture.endpoint, Some(&owner), &payload).await,
        response
    );
    let mut changed = payload.clone();
    changed["draft_file_keys"] = json!([Uuid::new_v4()]);
    assert_eq!(
        send(client, fixture.endpoint, Some(&owner), &changed)
            .await
            .0,
        StatusCode::CONFLICT
    );
    let receipt = response.1;
    assert_eq!(receipt["resource_uris"], json!([]));
    let files = receipt["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    let file = &files[0];
    let id: Uuid = serde_json::from_value(file["id"].clone()).unwrap();
    let uri = file["uri"].as_str().unwrap();
    assert!(uri.starts_with("chat://") && uri.ends_with(&format!("/{id}")));
    assert_eq!(file["name"], "private.png");
    assert_eq!(file["size_bytes"], bytes.len());
    if selection == Selection::KeyOnly {
        assert_eq!(draft_http::request(client, url, &owner, None).await, saved);
        let retained: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM chat_draft_files d JOIN file_aliases a ON a.file_id=d.file_id
             WHERE d.id=$1 AND d.file_id=$2 AND a.uri LIKE 'chat-draft://%')",
        )
        .bind(key)
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(retained);
        let mut duplicate = payload.clone();
        duplicate["client_message_id"] = json!(Uuid::new_v4());
        let refused = send(client, fixture.endpoint, Some(&owner), &duplicate).await;
        assert_eq!(refused.0, StatusCode::CONFLICT, "{refused:?}");
        assert_eq!(refused.1["detail"]["code"], "draft_file_unavailable");
        assert_eq!(draft_http::request(client, url, &owner, None).await, saved);
        // Retiring the private alias must leave the published file readable.
        let clear = json!({"expected_revision":revision+1,"mutation_key":Uuid::new_v4(),"content":null});
        let cleared = draft_http::request(client, url, &owner, Some(&clear)).await;
        assert_eq!(cleared.0, StatusCode::OK, "{cleared:?}");
        let replay = send(client, fixture.endpoint, Some(&owner), &payload).await;
        assert_eq!(replay.0, StatusCode::CREATED);
        assert_eq!(replay.1, receipt);
    }
    let transferred: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM chat_draft_files WHERE id=$1 OR file_id=$2)
         AND (SELECT array_agg(uri::text) FROM file_aliases WHERE file_id=$2) = ARRAY[$3::text]",
    )
    .bind(key)
    .bind(id)
    .bind(uri)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(transferred);
    let current = draft_http::request(client, url, &owner, None).await;
    assert_eq!(current.1["revision"], revision + 2);
    assert!(current.1["content"].is_null());
    let download = format!("{}/files/{id}", url.strip_suffix("/draft").unwrap());
    assert_eq!(
        client
            .get(download)
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap()
            .as_ref(),
        bytes.as_slice()
    );
    delivered(pool, provider, &receipt).await;
    assert_eq!(provider.seen.lock().unwrap().len(), before + 1);
}

async fn delivered(pool: &sqlx::PgPool, provider: &Provider, receipt: &Value) {
    let uri = receipt["files"][0]["uri"].as_str().unwrap();
    let input: Uuid = serde_json::from_value(receipt["id"].clone()).unwrap();
    let (round, attempt): (Uuid, Uuid) = sqlx::query_as(
        "SELECT a.round_id,a.id FROM public.conversation_round_attempts a
         JOIN public.conversation_round_messages l ON l.round_id=a.round_id
         WHERE l.message_id=$1 AND l.role='input'",
    )
    .bind(input)
    .fetch_one(pool)
    .await
    .unwrap();
    wait_fragment(pool, attempt).await;
    let sent = provider.seen.lock().unwrap().last().unwrap()["input"].to_string();
    assert!(sent.contains(uri));
    if receipt["files"].as_array().unwrap().len() == 1 {
        assert!(sent.contains(&format!("data:image/png;base64,{PNG}")));
    } else {
        for reference in receipt["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| &f["uri"])
            .chain(receipt["resource_uris"].as_array().unwrap())
        {
            assert!(sent.contains(reference.as_str().unwrap()));
        }
    }
    provider.release.notify_one();
    wait_round(pool, round, "SUCCEEDED").await;
}

pub(super) async fn fallback(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    url: &str,
    fixture: &draft_http::Fixture<'_>,
    provider: &Provider,
) {
    let before = provider.seen.lock().unwrap().len();
    let owner = draft_http::browser(pool, fixture).await;
    let client_id = Uuid::new_v4();
    let name = format!("{client_id}.png");
    let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, PNG).unwrap();
    let pending_key = Uuid::new_v4();
    let pending = json!({"expected_revision":0,"mutation_key":Uuid::new_v4(),"content":{
        "client_message_id":client_id,"text":QUESTION,"files":[{"key":pending_key,"name":name,"mime":"image/png","size":bytes.len(),"uploaded":false}]
    }});
    let saved = draft_http::request(client, url, &owner, Some(&pending)).await;
    assert_eq!(saved.0, StatusCode::OK, "{saved:?}");
    let upload_missing = json!({"client_message_id":client_id,"text":QUESTION,"draft_revision":1,"draft_file_keys":[pending_key]});
    let missing = send(client, fixture.endpoint, Some(&owner), &upload_missing).await;
    assert_eq!(missing.1["detail"]["code"], "draft_file_unavailable");
    assert_eq!(draft_http::request(client, url, &owner, None).await, saved);
    let endpoint = format!("{}/attachments", url.strip_suffix("/draft").unwrap());
    let upload = |token: &str, data: Vec<u8>, declared: &str| {
        let file = Part::bytes(data)
            .mime_str(declared)
            .unwrap()
            .file_name(name.clone());
        let form = Form::new()
            .text("draft_revision", "1")
            .part("files", file)
            .text("client_message_id", client_id.to_string())
            .text("language", "en")
            .text("composer_text", json!(QUESTION).to_string())
            .text("text_format", "composer");
        client
            .post(&endpoint)
            .bearer_auth(token)
            .multipart(form)
            .send()
    };
    let count = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM files WHERE name=$1")
            .bind(&name)
            .fetch_one(pool)
    };
    assert_eq!(
        upload(fixture.reader, bytes.clone(), "image/png")
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(count().await.unwrap(), 0);
    let mismatch = upload(&owner, bytes.clone(), "image/pjpeg").await.unwrap();
    assert_eq!(mismatch.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(count().await.unwrap(), 0);
    assert_eq!(draft_http::request(client, url, &owner, None).await, saved);
    let response = upload(&owner, bytes.clone(), "image/x-png").await.unwrap();
    let status = response.status();
    let receipt = response.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    assert_eq!(receipt["files"][0]["name"], name);
    assert_eq!(
        upload(&owner, bytes.clone(), "image/png")
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        receipt
    );
    let mut changed = bytes;
    changed.push(0);
    assert_eq!(
        upload(&owner, changed, "image/png").await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(count().await.unwrap(), 1);
    assert_eq!(
        draft_http::request(client, url, &owner, None).await,
        (StatusCode::OK, json!({"revision":2,"content":null}))
    );
    delivered(pool, provider, &receipt).await;
    assert_eq!(provider.seen.lock().unwrap().len(), before + 1);

    let reference = &receipt["files"][0]["uri"];
    let key = Uuid::new_v4();
    let note = Part::bytes(b"Private note".to_vec())
        .file_name("note.txt")
        .mime_str("text/plain")
        .unwrap();
    client
        .post(format!("{url}/files/{key}"))
        .bearer_auth(&owner)
        .multipart(Form::new().part("file", note))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let mixed_id = Uuid::new_v4();
    let upload_mixed = |last: &str, references: Value| {
        let form = Form::new()
            .text("client_message_id", mixed_id.to_string())
            .text("draft_file_keys", key.to_string())
            .text("resource_uris", references.to_string())
            .part(
                "files",
                Part::bytes(b"first".to_vec()).file_name("first.txt"),
            )
            .part(
                "files",
                Part::bytes(last.as_bytes().to_vec()).file_name("last.txt"),
            );
        client
            .post(&endpoint)
            .bearer_auth(&owner)
            .multipart(form)
            .send()
    };
    // A denied reference rolls back both registrations without consuming the private file.
    let unavailable = format!("chat://missing/{}", Uuid::new_v4());
    assert_eq!(
        upload_mixed("second", json!([reference, unavailable]))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let mixed = upload_mixed("second", json!([reference]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let files = mixed["files"].as_array().unwrap();
    assert_eq!(
        files
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["note.txt", "first.txt", "last.txt"]
    );
    assert_eq!(mixed["resource_uris"], json!([reference]));
    let replay = upload_mixed("second", json!([reference]))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(replay, mixed);
    assert_eq!(
        upload_mixed("changed", json!([reference]))
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    delivered(pool, provider, &mixed).await;
    assert_eq!(provider.seen.lock().unwrap().len(), before + 2);
}
