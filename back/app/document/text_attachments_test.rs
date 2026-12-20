use std::{fs, path::PathBuf, time::Duration};

use axum::http::{StatusCode, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::core::{http::AppState, storage};

use super::agent_library::tests::{agent, document, user};

struct Store {
    root: PathBuf,
    files: Vec<PathBuf>,
}

impl Store {
    async fn publish_fixture(
        &mut self,
        db: &mut PgConnection,
        document: Uuid,
        name: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Value {
        let id = Uuid::new_v4();
        let key = storage::file_key(id);
        let path = self.root.join(&key);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        self.files.push(path);
        sqlx::query(
            "INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
             VALUES($1,$2,$3,$4,$5,'disk',$6)",
        )
        .bind(id)
        .bind(name)
        .bind(mime)
        .bind(bytes.len() as i64)
        .bind(hex::encode(Sha256::digest(bytes)))
        .bind(key)
        .execute(&mut *db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO public.document_attachments(id,document_id) VALUES($1,$2)")
            .bind(id)
            .bind(document)
            .execute(db)
            .await
            .unwrap();
        json!({"id":id,"name":name,"media_type":mime,"size_bytes":bytes.len(),"created_at":"2024-01-01T10:00:00Z"})
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        for path in &self.files {
            let _ = fs::remove_file(path);
        }
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL, file store and thumbnail cache"]
async fn postgres_document_text_editor_resolves_inline_bytes_with_current_acl() {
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
    let root = storage::configured_file_root().expect("disposable managed store root");
    let thumbnail_root = std::env::var_os("GALARIS_THUMBNAIL_ROOT")
        .map(PathBuf::from)
        .filter(|root| root.starts_with(std::env::temp_dir()))
        .expect("disposable thumbnail cache under TMPDIR");
    fs::create_dir_all(&root).unwrap();
    let mut store = Store {
        root,
        files: Vec::new(),
    };
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await.unwrap();
    let store_id: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let marker = store.root.join(".store-uuid");
    match fs::read_to_string(&marker) {
        Ok(existing) => assert_eq!(existing.trim(), store_id.to_string()),
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => {
            fs::write(marker, store_id.to_string()).unwrap()
        }
        Err(cause) => panic!("cannot read disposable store identity: {cause}"),
    }
    let (owner, owner_token) = user(&mut tx, &["DOCUMENT_ACCESS", "DOCUMENT_EDIT"]).await;
    let (reader, reader_token) = user(&mut tx, &["DOCUMENT_ACCESS", "DOCUMENT_EDIT"]).await;
    let (unlicensed, no_document_privilege) = user(&mut tx, &["FILE_ACCESS"]).await;
    let reader_agent = agent(&mut tx, reader, "Synthetic Attachment Reader", false).await;
    let (id, share) = document(&mut tx, Some(owner), None, "text", &[]).await;
    let (other, _) = document(&mut tx, Some(reader), None, "text", &[]).await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="5"><animate attributeName="r" values="4;5" dur="2s"/></circle><script>window.synthetic=true</script></svg>"#;
    let image = store
        .publish_fixture(&mut tx, id, "Schéma été.svg", "image/svg+xml", svg)
        .await;
    let attachment = image["id"].as_str().unwrap();
    let script = b"export const synthetic = 42;\n";
    let source = store
        .publish_fixture(&mut tx, id, "synthetic.ts", "video/mp2t", script)
        .await;
    let source_id = source["id"].as_str().unwrap();
    let html = format!(
        "<p>Text editor opens a picture</p><p><img src=\"document://{id}/attachments/{attachment}\" alt=\"Synthetic drawing\"></p>"
    );
    sqlx::query("UPDATE public.documents SET content=$2,content_hash=$3,metadata=$4 WHERE id=$1")
        .bind(id)
        .bind(&html)
        .bind(hex::encode(Sha256::digest(html.as_bytes())))
        .bind(json!({"document_attachments":[image,source]}))
        .execute(&mut *tx)
        .await
        .unwrap();
    // A forged pointer in another document cannot lend authority to these bytes.
    sqlx::query("UPDATE public.documents SET metadata=$2 WHERE id=$1")
        .bind(other)
        .bind(json!({"document_attachments":[image]}))
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(share).bind(reader_agent).execute(&mut *tx).await.unwrap();

    // Chat admission must preserve every input slot. Pairing an authorized
    // file with a different parent cannot borrow the real parent's rights.
    let (owned, _) = document(&mut tx, None, Some(reader_agent), "text", &[]).await;
    let evidence = store.publish_fixture(&mut tx, owned, "notes.txt", "text/plain", b"Notes").await;
    let file = Uuid::parse_str(evidence["id"].as_str().unwrap()).unwrap();
    sqlx::query("UPDATE public.documents SET metadata=$2 WHERE id=$1")
        .bind(owned).bind(json!({"document_attachments":[evidence]}))
        .execute(&mut *tx).await.unwrap();
    let requested = [(owned, file), (other, file), (owned, file)];
    let admitted = super::lock_owned_attachments(&mut tx, &requested, reader_agent, reader, None)
        .await.unwrap();
    assert_eq!(
        admitted.iter().map(|item| item.as_ref().map(|entry| entry.id)).collect::<Vec<_>>(),
        [Some(file), None, Some(file)],
    );
    let denied = super::lock_owned_attachments(&mut tx, &requested, reader_agent, unlicensed, None)
        .await.unwrap();
    assert!(denied.iter().all(Option::is_none));
    tx.commit().await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/documents", listener.local_addr().unwrap());
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, super::routes().with_state(state))
            .await
            .unwrap()
    });
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let imported = super::import::tests::import_original(
        &pool, &client, &base, owner, &owner_token, &reader_token,
    )
    .await;
    store.files.push(store.root.join(storage::file_key(imported)));
    let detail = client
        .get(format!("{base}/{id}?agent_id={reader_agent}"))
        .bearer_auth(&reader_token)
        .send()
        .await
        .unwrap();
    assert_eq!(detail.status(), StatusCode::OK);
    let page: Value = detail.json().await.unwrap();
    assert_eq!(page["item"]["payload"]["text"], html);

    let path = format!("{base}/{id}/attachments/{attachment}");
    let delegated = format!("{path}?agent_id={reader_agent}");
    let file_id = Uuid::parse_str(attachment).unwrap();
    let copy = || {
        client
            .post(&base)
            .bearer_auth(&reader_token)
            .header("x-editorial-profile-version", "1")
            .json(
                &json!({"owner_kind":"user","owner_id":reader,"title":"Copied illustration",
            "import_from":{"agent_id":reader_agent,"uri":format!("document://{id}")}}),
            )
            .send()
    };
    // A parent grant alone cannot serve bytes when the file projection is absent.
    sqlx::query("DELETE FROM file_agent_access WHERE file_id=$1 AND agent_id=$2")
        .bind(file_id).bind(reader_agent).execute(&pool).await.unwrap();
    assert_eq!(copy().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(client.get(&delegated).bearer_auth(&reader_token).send().await.unwrap().status(),
        StatusCode::NOT_FOUND);
    assert_eq!(client.get(&path).bearer_auth(&owner_token).send().await.unwrap().status(),
        StatusCode::OK);
    sqlx::query("SELECT refresh_file_access(ARRAY[$1::uuid])")
        .bind(file_id)
        .execute(&pool)
        .await
        .unwrap();
    let copied: Value = copy()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let destination: Uuid = serde_json::from_value(copied["id"].clone()).unwrap();
    let attachments = copied["metadata"]["document_attachments"]
        .as_array()
        .unwrap();
    assert_eq!(attachments.len(), 2);
    for entry in attachments {
        let key: Uuid = serde_json::from_value(entry["id"].clone()).unwrap();
        assert_ne!(key, file_id);
        assert_ne!(key.to_string(), source_id);
        store.files.push(store.root.join(storage::file_key(key)));
    }
    let copied_image = attachments[0]["id"].as_str().unwrap();
    let copied_content = sqlx::query_scalar::<_, String>(
        "SELECT r.content FROM document_revisions r JOIN documents d ON d.id=r.document_id
         WHERE d.id=$1 AND d.revision=1 AND r.revision=1 AND d.metadata=r.metadata AND r.content=d.content"
    ).bind(destination).fetch_one(&pool).await.unwrap();
    assert_eq!(
        copied_content,
        html.replace(
            &format!("document://{id}/attachments/{attachment}"),
            &format!("document://{destination}/attachments/{copied_image}")
        )
    );
    let response = client
        .get(&delegated)
        .bearer_auth(&reader_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "opening the exact rich-text image URL must succeed"
    );
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/svg+xml");
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        "inline; filename*=utf-8''Sch%C3%A9ma%20%C3%A9t%C3%A9.svg"
    );
    let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(
        csp.starts_with("sandbox; default-src 'none'")
            && !csp.contains("allow-scripts")
            && !csp.contains("allow-same-origin")
    );
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(
        response.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    assert_eq!(response.bytes().await.unwrap().as_ref(), svg);

    let preview = format!("{delegated}&preview=true");
    let response = client
        .get(&preview)
        .header(header::RANGE, "bytes=1-7")
        .bearer_auth(&reader_token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response.headers()[header::CONTENT_RANGE],
        format!("bytes 1-7/{}", svg.len())
    );
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename*=utf-8''Sch%C3%A9ma%20%C3%A9t%C3%A9.svg"
    );
    assert_eq!(response.bytes().await.unwrap().as_ref(), &svg[1..8]);

    let source_response = client
        .get(format!("{base}/{id}/attachments/{source_id}"))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(source_response.status(), StatusCode::OK);
    assert_eq!(
        source_response.headers()[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert!(
        source_response.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(
        source_response.headers()[header::CONTENT_SECURITY_POLICY],
        "sandbox; default-src 'none'"
    );
    assert_eq!(source_response.bytes().await.unwrap().as_ref(), script);

    let status = async |url: &str, token: &str| {
        client
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status()
    };
    assert_eq!(
        client.get(&path).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status(&path, &no_document_privilege).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(status(&path, &reader_token).await, StatusCode::FORBIDDEN);
    assert_eq!(
        status(&delegated, &owner_token).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status(
            &format!("{base}/{other}/attachments/{attachment}"),
            &reader_token
        )
        .await,
        StatusCode::NOT_FOUND
    );

    let rename = |doc: Uuid, jwt: &str, name: &str| client
        .patch(format!("{base}/{doc}/attachments/{attachment}"))
        .bearer_auth(jwt).header("content-type","application/json")
        .body(json!({"name":name}).to_string());
    assert_eq!(rename(id,&no_document_privilege,"hidden").send().await.unwrap().status(),StatusCode::FORBIDDEN);
    assert_eq!(rename(id,&reader_token,"private").send().await.unwrap().status(),StatusCode::FORBIDDEN);
    assert_eq!(rename(other,&reader_token,"forged").send().await.unwrap().status(),StatusCode::NOT_FOUND);
    assert_eq!(rename(id,&owner_token,"../file").send().await.unwrap().status(),StatusCode::UNPROCESSABLE_ENTITY);
    let response = rename(id,&owner_token,"  Cafe\u{301}.svg  ").send().await.unwrap();
    assert_eq!(response.status(),StatusCode::OK);
    let renamed: Value = response.json().await.unwrap();
    assert_eq!(renamed["name"],"Café.svg");
    let stable: (i32,i32,String) = sqlx::query_as(
        "SELECT d.revision,d.lock_version,f.name FROM documents d JOIN files f ON f.id=$2 WHERE d.id=$1"
    ).bind(id).bind(Uuid::parse_str(attachment).unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!(stable,(1,1,"Café.svg".into()));
    assert_eq!(client.get(&delegated).bearer_auth(&reader_token).send().await.unwrap()
        .bytes().await.unwrap().as_ref(),svg);

    // A withdrawn image still renders in historical revisions, governed by the
    // same present-day parent ACL, not by the former reader's access.
    let bundle = |doc: Uuid, jwt: &str, snapshot: &str| client
        .post(format!("{base}/{doc}/export-bundle"))
        .bearer_auth(jwt).header("content-type","application/json")
        .body(json!({"html":snapshot}).to_string());
    assert_eq!(bundle(id,&reader_token,&html).send().await.unwrap().status(),StatusCode::FORBIDDEN);
    assert_eq!(bundle(other,&reader_token,&html).send().await.unwrap().status(),StatusCode::NOT_FOUND);
    let thumb = format!("{path}/thumbnail?cached_only=1&agent_id={reader_agent}");
    let queued = client.get(&thumb).bearer_auth(&reader_token).send().await.unwrap();
    assert_eq!(queued.status(), StatusCode::NOT_FOUND);
    assert_eq!(queued.json::<Value>().await.unwrap()["detail"], "Thumbnail pending");
    assert_eq!(status(&thumb, &owner_token).await, StatusCode::NOT_FOUND);
    assert_eq!(status(&format!("{path}/thumbnail?cached_only=wrong"), &owner_token).await,
        StatusCode::UNPROCESSABLE_ENTITY);
    let print = |token:&str,html:&str,version:i32| client.post(format!("{base}/{id}/thumbnail"))
        .bearer_auth(token).json(&json!({"html":html,"revision":1,"lock_version":version})).send();
    let graph_thumbnail = format!("{base}/{id}/thumbnail");
    assert_eq!(status(&graph_thumbnail, &no_document_privilege).await, StatusCode::FORBIDDEN);
    assert_eq!(status(&graph_thumbnail, &reader_token).await, StatusCode::NO_CONTENT);
    assert_eq!(print(&no_document_privilege, &html, 1).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(print(&reader_token, &html, 2).await.unwrap().status(), StatusCode::CONFLICT);
    assert_eq!(print(&owner_token, "", 1).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    let blank = print(&owner_token, " ", 1).await.unwrap();
    assert_eq!(blank.status(), StatusCode::NO_CONTENT);
    assert_eq!(blank.headers()[header::CACHE_CONTROL], "private, no-store");
    // The test container starts with empty storage. Seed the same cache entry
    // the preview worker would have produced under the configured mount.
    let thumbnail = {
        let uri = format!("document://{id}/attachments/{attachment}");
        let key = hex::encode(Sha256::digest(uri));
        let shard = thumbnail_root.join(&key[..2]).join(&key[2..4]);
        fs::create_dir_all(&shard).unwrap();
        let thumbnail = shard.join(format!("{key}.webp"));
        fs::write(&thumbnail, b"synthetic preview").unwrap();
        store.files.push(thumbnail.clone());
        thumbnail
    };
    let detach = |jwt: &str| client.delete(&path).bearer_auth(jwt);
    {
        let cached = client.get(&thumb).bearer_auth(&reader_token).send().await.unwrap();
        assert_eq!(cached.status(), StatusCode::OK);
        assert_eq!(cached.headers()[header::CONTENT_TYPE], "image/webp");
        assert_eq!(cached.headers()[header::CACHE_CONTROL], "private, no-store");
        assert_eq!(cached.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(cached.bytes().await.unwrap().as_ref(), b"synthetic preview");
        // A warm preview must follow the selected principal on every read.
        // The reader manages an authorized agent but loses their personal grant.
        let personal_thumb = format!("{path}/thumbnail?cached_only=true");
        sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id,can_write)
            VALUES(gen_random_uuid(),$1,$2,false)")
            .bind(share).bind(reader).execute(&pool).await.unwrap();
        for url in [&path, &personal_thumb] {
            assert_eq!(status(url, &reader_token).await, StatusCode::OK);
        }
        sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1 AND user_id=$2")
            .bind(share).bind(reader).execute(&pool).await.unwrap();
        for url in [&path, &personal_thumb] {
            assert_eq!(status(url, &reader_token).await, StatusCode::FORBIDDEN);
        }
        assert_eq!(status(&thumb, &reader_token).await, StatusCode::OK);

        // The printer's cache identity includes the submitted snapshot. The
        // reader can use the managed Agent fallback only on the document route.
        let hash=hex::encode(Sha256::digest(html.as_bytes()));
        let key=Uuid::new_v5(&id,format!("first-page-webp/{hash}/{hash}").as_bytes());
        let name=id.to_string();
        let folder=thumbnail_root.join("documents").join(&name[..2]).join(&name[2..4]).join(&name);
        fs::create_dir_all(&folder).unwrap();
        let file=folder.join(format!("{key}.webp"));
        fs::write(&file,b"synthetic print").unwrap();
        store.files.push(file);
        sqlx::query("UPDATE documents SET thumbnail_id=$2 WHERE id=$1")
            .bind(id).bind(key).execute(&pool).await.unwrap();
        let graph=client.get(&graph_thumbnail).bearer_auth(&reader_token).send().await.unwrap();
        assert_eq!(graph.status(), StatusCode::OK);
        assert_eq!(graph.bytes().await.unwrap().as_ref(), b"synthetic print");
        let cached=print(&reader_token,&html,1).await.unwrap();
        assert_eq!(cached.status(), StatusCode::OK);
        assert_eq!(cached.headers()[header::CONTENT_TYPE], "image/webp");
        assert_eq!(cached.headers()[header::CACHE_CONTROL], "private, no-store");
        assert_eq!(cached.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(cached.bytes().await.unwrap().as_ref(), b"synthetic print");
        assert_eq!(print(&reader_token," ",1).await.unwrap().status(),StatusCode::NO_CONTENT);
        assert_eq!(print(&reader_token,&html,1).await.unwrap().status(),StatusCode::OK);
    }
    assert_eq!(detach(&reader_token).send().await.unwrap().status(),StatusCode::FORBIDDEN);
    assert_eq!(fs::read(&thumbnail).unwrap(), b"synthetic preview");
    assert_eq!(detach(&owner_token).send().await.unwrap().status(),StatusCode::NO_CONTENT);
    assert!(!thumbnail.try_exists().unwrap());
    assert_eq!(detach(&owner_token).send().await.unwrap().status(),StatusCode::NOT_FOUND);
    let retained: (i32,i32,bool,Value,i64) = sqlx::query_as(
        "SELECT d.revision,d.lock_version,a.active,d.metadata,
            (SELECT count(*) FROM memory_automation_jobs WHERE kind='document_projection'
              AND payload->>'identity'=d.id::text)
         FROM documents d JOIN document_attachments a ON a.document_id=d.id WHERE d.id=$1 AND a.id=$2"
    ).bind(id).bind(Uuid::parse_str(attachment).unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!(retained,(1,2,false,json!({
        "document_attachments":[source],"retained_document_attachments":[image]
    }),2));
    assert_eq!(status(&delegated, &reader_token).await, StatusCode::OK);
    // The exported snapshot only includes retained bytes still referenced by its HTML.
    use std::io::{Cursor,Read};
    for include in [false,true] {
        let snapshot = if include { format!("{html}<p>Draft</p>") } else { "<p>Draft</p>".into() };
        let response = bundle(id,&owner_token,&snapshot).send().await.unwrap();
        assert_eq!(response.status(),StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL],"no-store");
        let mut archive = zip::ZipArchive::new(Cursor::new(response.bytes().await.unwrap())).unwrap();
        assert_eq!(archive.len(),if include { 3 } else { 2 });
        let mut page = String::new();
        archive.by_name("document.html").unwrap().read_to_string(&mut page).unwrap();
        assert!(page.contains("<p>Draft</p>") && !page.contains("document://"));
        assert!(archive.by_name(&format!("attachments/{source_id}-synthetic.ts")).is_ok());
        if include {
            assert!(page.contains("Caf%C3%A9.svg"));
            let mut original = Vec::new();
            archive.by_name(&format!("attachments/{attachment}-Café.svg")).unwrap()
                .read_to_end(&mut original).unwrap();
            assert_eq!(original, svg);
        }
    }
    assert_eq!(rename(id,&owner_token,"retained").send().await.unwrap().status(),StatusCode::NOT_FOUND);
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1 AND agent_id=$2")
        .bind(share)
        .bind(reader_agent)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        status(&delegated, &reader_token).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(status(&preview, &reader_token).await, StatusCode::FORBIDDEN);
    assert_eq!(status(&thumb, &reader_token).await, StatusCode::FORBIDDEN);
    assert_eq!(print(&reader_token,&html,2).await.unwrap().status(),StatusCode::NOT_FOUND);
    assert_eq!(status(&path, &owner_token).await, StatusCode::OK);
    sqlx::query("UPDATE public.documents SET metadata='{}'::jsonb WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(status(&path, &owner_token).await, StatusCode::NOT_FOUND);
    // Publication needs a current writer and a verified raster. A failed
    // stream must not introduce any reference into the manifest.
    let upload = |token:&str, data:Vec<u8>| {
        let part = reqwest::multipart::Part::bytes(data).file_name("sample.png")
            .mime_str("image/png").unwrap();
        client.post(format!("{base}/{id}/attachments")).bearer_auth(token)
            .multipart(reqwest::multipart::Form::new().part("file", part))
    };
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 1).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = png.into_inner();
    assert_eq!(upload(&reader_token, png.clone()).send().await.unwrap().status(),StatusCode::FORBIDDEN);
    assert_eq!(upload(&owner_token, b"broken".to_vec()).send().await.unwrap().status(),StatusCode::UNPROCESSABLE_ENTITY);
    let response = upload(&owner_token, png.clone()).send().await.unwrap();
    assert_eq!(response.status(),StatusCode::CREATED);
    let entry: Value = response.json().await.unwrap();
    let key = Uuid::parse_str(entry["id"].as_str().unwrap()).unwrap();
    store.files.push(store.root.join(storage::file_key(key)));
    assert_eq!(entry["name"], "sample.png");
    assert_eq!(entry["size_bytes"], png.len());
    let published = format!("{base}/{id}/attachments/{key}");
    assert_eq!(status(&published, &reader_token).await, StatusCode::FORBIDDEN);
    let bytes = client.get(&published).bearer_auth(&owner_token).send().await.unwrap().bytes().await.unwrap();
    assert_eq!(bytes.as_ref(),png.as_slice());
    let manifest: (i32,i32,String) = sqlx::query_as(
        "SELECT d.revision,jsonb_array_length(d.metadata->'document_attachments'),f.sha256
         FROM documents d JOIN document_attachments a ON a.document_id=d.id AND a.active
         JOIN files f ON f.id=a.id JOIN file_aliases u ON u.file_id=f.id
         WHERE d.id=$1 AND f.id=$2 AND u.uri=$3"
    ).bind(id).bind(key).bind(format!("document://{id}/attachments/{key}"))
        .fetch_one(&pool).await.unwrap();
    assert_eq!(manifest,(1,1,hex::encode(Sha256::digest(&png))));
    let mut db = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO share_grants(id,share_id,agent_id,can_write)
                 VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(share).bind(reader_agent).execute(&mut *db).await.unwrap();
    let shared = crate::app::file_share::open_managed_file(&mut db, &store.root, reader_agent, key)
        .await.unwrap();
    assert_eq!(shared.sha256, manifest.2);
    sqlx::query("DELETE FROM share_grants WHERE share_id=$1 AND agent_id=$2")
        .bind(share).bind(reader_agent).execute(&mut *db).await.unwrap();
    assert!(crate::app::file_share::managed_metadata(&mut db, reader_agent, &[key])
        .await.unwrap().is_empty());
    db.rollback().await.unwrap();
    {
        let url=format!("{published}/thumbnail");
        let poll=format!("{url}?cached_only=true");
        let digest=hex::encode(Sha256::digest(format!("document://{id}/attachments/{key}")));
        let file=thumbnail_root.join(&digest[..2]).join(&digest[2..4]).join(format!("{digest}.webp"));
        store.files.push(file.clone());
        assert_eq!(status(&poll,&owner_token).await, StatusCode::NOT_FOUND);
        assert!(!file.exists());
        assert_eq!(status(&url,&owner_token).await,StatusCode::NOT_FOUND);
        let ready=tokio::time::timeout(Duration::from_secs(8),async{
            loop {
                let result=client.get(&poll).bearer_auth(&owner_token).send().await.unwrap();
                if result.status()==StatusCode::OK {break result;}
                assert_eq!(result.status(),StatusCode::NOT_FOUND);
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }).await.expect("background PNG derivative");
        assert_eq!(ready.headers()[header::CONTENT_TYPE],"image/webp");
        let bytes=ready.bytes().await.unwrap();
        let preview=image::load_from_memory_with_format(&bytes,image::ImageFormat::WebP).unwrap();
        assert_eq!((preview.width(),preview.height()),(2,1));
        assert_eq!(bytes.as_ref(),fs::read(file).unwrap().as_slice());
        assert_eq!(status(&poll,&reader_token).await,StatusCode::FORBIDDEN);
        // Check the same cached derivative through a managed agent. Revoking
        // its grant must take effect even while the owner can still read it.
        let as_agent = format!("{poll}&agent_id={reader_agent}");
        sqlx::query("INSERT INTO share_grants(id,share_id,agent_id,can_write)
            VALUES(gen_random_uuid(),$1,$2,false)")
            .bind(share).bind(reader_agent).execute(&pool).await.unwrap();
        assert_eq!(status(&as_agent, &reader_token).await, StatusCode::OK);
        assert_eq!(status(&poll, &reader_token).await, StatusCode::FORBIDDEN);
        sqlx::query("DELETE FROM share_grants WHERE share_id=$1 AND agent_id=$2")
            .bind(share).bind(reader_agent).execute(&pool).await.unwrap();
        assert_eq!(status(&as_agent, &reader_token).await, StatusCode::FORBIDDEN);
        assert_eq!(status(&poll, &owner_token).await, StatusCode::OK);
    }
    server.abort();
}
