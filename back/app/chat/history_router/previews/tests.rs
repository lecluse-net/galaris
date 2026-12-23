use super::*;
use crate::{
    app::chat::{
        message_router::tests::token,
        push_delivery::tests::{Fixture, test_pool},
    },
    core::params::{self, crypto::Encryption},
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_chat_preview_requires_room_and_document_access() {
    let pool = test_pool().await;
    let member = Fixture::new(&pool).await;
    let room = member.room;
    let (email, agent): (String,i32) = sqlx::query_as(
        "SELECT u.email,m.agent_id FROM users u CROSS JOIN messenger_users m WHERE u.id=$1 AND m.id=$2",
    ).bind(member.viewer).bind(member.sender).fetch_one(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let message = member.append(&mut tx, member.sender, false).await;
    let live = Uuid::new_v4();
    let deleted = Uuid::new_v4();
    for (id, title, historical) in [(live, "Shared", false), (deleted, "Past", true)] {
        sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'document')")
            .bind(id)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO documents(id,title,provider_code,resource_id,content_hash,share_id,
                     share_kind,content,owner_agent_id,content_profile_version,deleted_at)
                     VALUES($1,$2,'native',$1::uuid::text,'synthetic',$1,'document','<p>Preview</p>',$3,1,
                            CASE WHEN $4 THEN now() END)")
            .bind(id).bind(title).bind(agent).bind(historical).execute(&mut *tx).await.unwrap();
    }
    sqlx::query("UPDATE messenger_messages SET text=$2 WHERE id=$1")
        .bind(message)
        .bind(format!(
            "See (document://{live}). document://{deleted} document://{live} document://{}",
            Uuid::new_v4()
        ))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(member.viewer, &email, member.role, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/chat/rooms/{room}/messages",
        listener.local_addr().unwrap()
    );
    let app = super::super::routes().with_state(AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let read = |id: Uuid, query: &str| {
        client
            .get(format!("{base}/{id}/previews{query}"))
            .bearer_auth(&bearer)
            .send()
    };
    assert_eq!(
        read(message, "?agent_id=oops").await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        read(Uuid::new_v4(), "").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read(message, &format!("?agent_id={agent}"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    member.grant("DOCUMENT_ACCESS", true).await;
    let entries = || async {
        read(message, "")
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Vec<Value>>()
            .await
            .unwrap()
    };
    let hidden = entries().await;
    assert_eq!(hidden.len(), 1);
    assert_eq!(hidden[0]["deleted"], true);
    assert_eq!(hidden[0]["title"], "Past");
    assert_eq!(hidden[0]["metadata"], json!({}));
    assert!(hidden[0]["content"].is_null());
    sqlx::query("UPDATE share_configs SET global_access=1 WHERE id=$1")
        .bind(live)
        .execute(&pool)
        .await
        .unwrap();
    let shown = entries().await;
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0]["title"], "Shared");
    assert_eq!(shown[0]["content_format"], "html");
    assert_eq!(shown[0]["description"], "Preview");
    assert_eq!(shown[1], hidden[0]);
    let task = Uuid::new_v4();
    let folder = Uuid::new_v4();
    sqlx::query("INSERT INTO work(id,agent_id,label,status,ai,cost)
                 VALUES($1,$2,'Visible work','SUCCESS',true,0)")
        .bind(task).bind(agent).execute(&pool).await.unwrap();
    sqlx::query("WITH config AS (
                    INSERT INTO share_configs(id,resource_kind) VALUES($1,'document') RETURNING id
                 )
                 INSERT INTO document_tags(id,share_id,share_kind,user_id,name)
                 SELECT $1,id,'document',$2,'Shared folder' FROM config")
        .bind(folder).bind(member.viewer).execute(&pool).await.unwrap();
    sqlx::query("UPDATE messenger_messages SET metadata=jsonb_build_object('resource_uris',$2::jsonb)
                 WHERE id=$1")
        .bind(message)
        .bind(json!([format!("document://folders/{folder}/"), format!("galaris://work/{task}")]))
        .execute(&pool).await.unwrap();
    assert_eq!(entries().await, shown);
    member.grant("WORK_ACCESS", true).await;
    sqlx::query("UPDATE share_configs SET global_access=1 WHERE id=$1")
        .bind(folder).execute(&pool).await.unwrap();
    let with_references = entries().await;
    assert_eq!(with_references[0]["title"], "Shared folder");
    assert_eq!(with_references[1]["title"], "Visible work");
    assert!(with_references[1]["content"].is_null());
    member.grant("WORK_ACCESS", false).await;
    sqlx::query("UPDATE share_configs SET global_access=0 WHERE id=$1")
        .bind(folder).execute(&pool).await.unwrap();
    assert_eq!(entries().await, shown);
    member.grant("DOCUMENT_ACCESS", false).await;
    assert_eq!(entries().await, hidden);
    sqlx::query("UPDATE messenger_messages SET metadata=jsonb_build_object('conversation_output_pending',true) WHERE id=$1")
        .bind(message).execute(&pool).await.unwrap();
    assert_eq!(
        read(message, "").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1")
        .bind(room)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        read(message, "").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin and a temporary thumbnail root"]
async fn postgres_chat_image_preview_checks_publication_and_live_read_access() {
    use file_share::thumbnail_cache;
    let root = thumbnail_cache::root();
    assert!(root.starts_with(std::env::temp_dir()));
    let pool = test_pool().await;
    let member = Fixture::new(&pool).await;
    let (email, agent): (String,i32) = sqlx::query_as(
        "SELECT u.email,m.agent_id FROM users u CROSS JOIN messenger_users m WHERE u.id=$1 AND m.id=$2",
    ).bind(member.viewer).bind(member.sender).fetch_one(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let message = member.append(&mut tx, member.sender, false).await;
    let other = member.append(&mut tx, member.sender, false).await;
    let document = Uuid::new_v4();
    let file = Uuid::new_v4();
    let web = format!("https://example.invalid/{message}");
    let html = format!("document://{document}/attachments/{file}");
    let owned = Uuid::new_v4();
    let managed = format!("file://{owned}");
    sqlx::query(
        "WITH page AS (
            INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
            VALUES($1,'owned.xhtml','application/xhtml+xml',42,repeat('1',64),'disk',$2)
            RETURNING id
         ) INSERT INTO public.file_owners(id,file_id,agent_id)
           SELECT gen_random_uuid(),id,$3 FROM page",
    )
    .bind(owned)
    .bind(crate::core::storage::file_key(owned))
    .bind(agent)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
                 VALUES($1,'page.html','text/html',42,repeat('0',64),'disk',$2)",
    )
    .bind(file)
    .bind(crate::core::storage::file_key(file))
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind,global_access) VALUES($1,'document',1) RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
             resource_id,content_hash,media_type,content,metadata)
         SELECT $1,config.id,'document','Synthetic page',$2,'native',
             $1::uuid::text,repeat('0',64),'text/html','',
             jsonb_build_object('document_attachments',jsonb_build_array(jsonb_build_object(
                'id',f.id,'name',f.name,'media_type',f.media_type,'size_bytes',f.size_bytes,'created_at',now())))
         FROM config, public.files f WHERE f.id=$3")
        .bind(document).bind(agent).bind(file).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO public.document_attachments(id,document_id) VALUES($1,$2)")
        .bind(file)
        .bind(document)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE messenger_messages SET text=$2 WHERE id=$1")
        .bind(message)
        .bind(format!("See ({web}#fragment) and {html} and {managed}"))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(member.viewer, &email, member.role, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/chat/rooms/{}/messages",
        listener.local_addr().unwrap(),
        member.room
    );
    let app = super::super::routes().with_state(AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let read = |id: Uuid, uri: &str| {
        client
            .get(format!("{base}/{id}/previews/image"))
            .bearer_auth(&bearer)
            .query(&[("uri", uri)])
    };
    assert_eq!(
        read(message, "").send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        read(message, &web).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let mut bytes = std::io::Cursor::new(Vec::new());
    ::image::RgbImage::new(2, 2)
        .write_to(&mut bytes, ::image::ImageFormat::WebP)
        .unwrap();
    let bytes = bytes.into_inner();
    for uri in [&web, &html, &managed] {
        assert!(thumbnail_cache::write(&root, uri, &bytes).await);
    }
    let entries: Vec<Value> = client
        .get(format!("{base}/{message}/previews"))
        .bearer_auth(&bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(entries[0]["uri"], web);
    assert_eq!(entries[0]["image_available"], true);
    assert_eq!(
        read(other, &web).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read(message, &web)
            .query(&[("agent_id", agent)])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    member.grant("CHAT_IMPERSONATE", true).await;
    assert_eq!(
        read(message, &web)
            .query(&[("agent_id", agent)])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    member.grant("CHAT_IMPERSONATE", false).await;
    assert_eq!(
        read(message, &html).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    member.grant("DOCUMENT_ACCESS", true).await;
    member.grant("AGENT_MANAGE_ALL", false).await;
    member.grant("FILE_ACCESS", true).await;
    assert_eq!(
        read(message, &managed).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    member.grant("AGENT_MANAGE_ALL", true).await;
    for uri in [&web, &html, &managed] {
        let response = read(message, uri)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(response.headers()["content-type"], "image/webp");
        assert_eq!(response.headers()["cache-control"], "private, max-age=3600");
        assert_eq!(response.headers()["x-content-type-options"], "nosniff");
        assert_eq!(response.bytes().await.unwrap().as_ref(), bytes.as_slice());
    }
    member.grant("FILE_ACCESS", false).await;
    assert_eq!(
        read(message, &managed).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    member.grant("AGENT_MANAGE_ALL", false).await;
    sqlx::query("UPDATE share_configs SET global_access=0 WHERE id=$1")
        .bind(document)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        read(message, &html).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("UPDATE messenger_messages SET metadata=jsonb_build_object('conversation_output_pending',true) WHERE id=$1")
        .bind(message).execute(&pool).await.unwrap();
    assert_eq!(
        read(message, &web).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1")
        .bind(member.room)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        read(message, &web).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the isolated browser executor"]
async fn postgres_chat_html_thumbnail_renders_script_and_rechecks_visibility() {
    let pool = test_pool().await;
    let member = Fixture::new(&pool).await;
    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(member.viewer).fetch_one(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let message = member.append(&mut tx, member.sender, false).await;
    sqlx::query("UPDATE messenger_messages SET text=$2 WHERE id=$1")
        .bind(message)
        .bind("Example\n```html\n<body><script>document.body.style.background='lime'</script></body>\n```")
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let bearer = token(member.viewer, &email, member.role, &key);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/chat/rooms/{}/messages",
        listener.local_addr().unwrap(),
        member.room
    );
    let app = super::super::routes().with_state(AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = crate::app::llm::provider_resources::client().unwrap();
    let read = |index| client.get(format!("{base}/{message}/previews/html/{index}")).bearer_auth(&bearer);
    assert_eq!(read(1).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    let response = read(0).send().await.unwrap().error_for_status().unwrap();
    assert_eq!(response.headers()["content-type"], "image/webp");
    let bytes = response.bytes().await.unwrap();
    let image = ::image::load_from_memory(&bytes).unwrap().to_rgb8();
    let [red, green, blue] = image.get_pixel(image.width()/2, image.height()/2).0;
    assert!(green > 220 && red < 30 && blue < 30);
    assert_eq!(read(0).send().await.unwrap().bytes().await.unwrap(), bytes);
    sqlx::query("UPDATE messenger_messages SET metadata=jsonb_build_object('conversation_output_pending',true) WHERE id=$1")
        .bind(message).execute(&pool).await.unwrap();
    assert_eq!(read(0).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1")
        .bind(member.room).execute(&pool).await.unwrap();
    assert_eq!(read(0).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    server.abort();
    let _ = server.await;
}
