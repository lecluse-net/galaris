use std::{fs, path::PathBuf, time::Duration};

use super::*;
use crate::app::contact::forget_http as handler;
use crate::core::storage::file_key;
use sha2::{Digest, Sha256};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        let root = std::env::temp_dir().join(format!("contact-forget-http-{}", Uuid::new_v4()));
        fs::create_dir(&root)?;
        Ok(Self(root))
    }

    fn file(&self, id: Uuid) -> std::io::Result<PathBuf> {
        let locator = id.to_string();
        let path = self.0.join(&locator[..2]).join(&locator);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, "Synthetic legacy bytes")?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn sealed_note(
    db: &mut PgConnection,
    agent: i32,
    contact: Option<Uuid>,
    locator: Uuid,
    historical: Uuid,
    inline: Option<&str>,
    metadata: Value,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,content,metadata)
         VALUES($1,$2,$3,'Synthetic note',repeat('0',64),$4,$5)",
    )
    .bind(id).bind(agent).bind(locator.to_string()).bind(inline).bind(metadata)
    .execute(&mut *db).await?;
    sqlx::query(
        "INSERT INTO public.memory_revisions(id,item_id,revision,provider_code,resource_id,content_hash,
                                                content_type,media_type,title,content)
         VALUES(gen_random_uuid(),$1,1,'native',$2,repeat('0',64),'text','text/markdown','Synthetic history',$3)",
    ).bind(id).bind(historical.to_string()).bind(inline).execute(&mut *db).await?;
    if let Some(contact) = contact {
        sqlx::query(
            "INSERT INTO public.memory_contact_items (id,owner_agent_id,contact_item_id,item_id,source_kind,source_ref)
             VALUES(gen_random_uuid(),$1,$2,$3,'synthetic',$4)",
        ).bind(agent).bind(contact).bind(id).bind(id.to_string()).execute(db).await?;
    }
    Ok(id)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and fixture legacy storage"]
async fn postgres_contact_forget_http_preserves_shares_counts_only_purged_bytes_and_fails_closed()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(
        (&*settings.app_env, &*settings.database.name),
        ("test", "rust_test")
    );
    let pool = database::pool(&settings.database);
    let scratch = Scratch::new()?;
    let managed = Scratch::new()?;
    let mut setup = pool.begin().await?;
    let editor = account(&mut setup, "CONTACT_EDIT").await?;
    let outsider = account(&mut setup, "CONTACT_EDIT").await?;
    let memory_only = account(&mut setup, "MEMORY_EDIT").await?;
    grant(&mut setup, outsider.role, "MEMORY_EDIT").await?;
    setup.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption =
        Arc::new(Encryption::from_master_key(Some(&master), false).expect("synthetic key"));
    let key = params::auth_key(&pool, &encryption).await?;
    let edit_token = token(&editor, &key)?;
    let outside_token = token(&outsider, &key)?;
    let memory_token = token(&memory_only, &key)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api/contacts", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let mut notices = sqlx::postgres::PgListener::connect_with(&pool).await?;
    notices.listen("galaris_realtime").await?;
    let bench = routes()
        .merge(handler::routes(crate::app::memory::CleanupRoots {
            legacy: scratch.0.clone(),
            managed: managed.0.clone(),
            legacy_binding: None,
        }))
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, bench).await });
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;

    let make_contact = |name| {
        http.post(&endpoint).json(&json!({"agent_id":editor.agent,
        "display_name":name,"coordinates":{"phone_numbers":[{"number":"020 7946 0958","country":"GB"}]}}))
        .bearer_auth(&edit_token)
    };
    let created = json_body(
        make_contact("Synthetic legacy contact").send().await?,
        StatusCode::CREATED,
    )
    .await?;
    let contact: Uuid = serde_json::from_value(created["memory_item_id"].clone())?;
    let blocked_card = json_body(
        make_contact("Synthetic attachment contact").send().await?,
        StatusCode::CREATED,
    )
    .await?;
    let blocked: Uuid = serde_json::from_value(blocked_card["memory_item_id"].clone())?;
    // Both creations commit before any deletion attempt. Check each notice
    // so an extra event from a denied or replayed deletion still fails below.
    for id in [contact, blocked] {
        let notice = tokio::time::timeout(Duration::from_secs(3), notices.recv()).await??;
        assert_eq!(
            serde_json::from_str::<Value>(notice.payload())?,
            json!({"name": "memory.update", "room": null, "data": {"id": id}})
        );
    }
    let endpoint_contact = format!("{endpoint}/{contact}");
    let endpoint_blocked = format!("{endpoint}/{blocked}");
    let forget = |jwt: &str| http.delete(&endpoint_contact).bearer_auth(jwt);

    {
        // The private File Share projection is live, not a separately retained JSON copy.
        let mut connection = pool.acquire().await?;
        let view = crate::app::contact::resources::read(&mut connection, editor.agent, contact)
            .await
            .expect("owner can read the resource")
            .expect("live Contact resource");
        assert_eq!(view["memory_item_id"], json!(contact));
        assert!(
            crate::app::contact::resources::read(&mut connection, outsider.agent, contact)
                .await
                .expect("foreign scope follows not-found semantics")
                .is_none()
        );
    }

    assert_eq!(
        http.delete(&endpoint_contact).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        forget(&edit_token).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        forget(&memory_token).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        forget(&outside_token).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        http.delete(format!("{endpoint}/not-a-uuid"))
            .bearer_auth(&edit_token)
            .send()
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let (own, old, shared, archived, retained_attachment) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let [
        own_file,
        old_file,
        shared_file,
        archived_file,
        attachment_file,
    ] = [own, old, shared, archived, retained_attachment].map(|id| scratch.file(id).unwrap());
    let mut tx = pool.begin().await?;
    let managed_id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *tx).await?;
    let disk_id: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&mut *tx).await?;
    fs::write(managed.0.join(".store-uuid"), disk_id.to_string())?;
    let managed_file = managed.0.join(file_key(managed_id));
    fs::create_dir_all(managed_file.parent().unwrap())?;
    let managed_bytes = b"Synthetic registered attachment";
    fs::write(&managed_file, managed_bytes)?;
    sqlx::query(
        "INSERT INTO public.files (id,name,media_type,size_bytes,sha256,backend,storage_key,deleted_at)
         VALUES($1,'Synthetic file','text/plain',$2,$3,'disk',$4,now())",
    )
    .bind(managed_id)
    .bind(managed_bytes.len() as i64)
    .bind(hex::encode(Sha256::digest(managed_bytes)))
    .bind(file_key(managed_id))
    .execute(&mut *tx).await?;
    let legacy = sealed_note(
        &mut tx,
        editor.agent,
        Some(contact),
        own,
        old,
        None,
        json!({}),
    )
    .await?;
    sealed_note(
        &mut tx,
        editor.agent,
        Some(contact),
        shared,
        archived,
        None,
        json!({}),
    )
    .await?;
    sealed_note(
        &mut tx,
        outsider.agent,
        None,
        shared,
        shared,
        None,
        json!({}),
    )
    .await?;
    let inline = Uuid::new_v4();
    sealed_note(
        &mut tx,
        editor.agent,
        Some(contact),
        inline,
        inline,
        Some("Synthetic inline"),
        json!({"retained_document_attachments":[{"id":managed_id}]}),
    )
    .await?;
    let pending = Uuid::new_v4();
    let unsupported = sealed_note(
        &mut tx,
        editor.agent,
        Some(blocked),
        pending,
        pending,
        Some("Preserve intact"),
        json!({"document_attachments":[{"id":retained_attachment}]}),
    )
    .await?;
    sqlx::query("CREATE SCHEMA IF NOT EXISTS galaris_migration")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS galaris_migration.memory_text_contents (
          table_name text NOT NULL,row_key uuid NOT NULL,resource_ref text NOT NULL,
          content text NOT NULL,sha256 text NOT NULL,size_bytes bigint NOT NULL,
          created_at timestamptz NOT NULL DEFAULT now(),PRIMARY KEY(table_name,row_key))",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO galaris_migration.memory_text_contents
          (table_name,row_key,resource_ref,content,sha256,size_bytes)
         VALUES('memory_revisions',$1,$2,'Synthetic archive',repeat('0',64),17)",
    )
    .bind(archived)
    .bind(archived.to_string())
    .execute(&mut *tx)
    .await?;
    grant(&mut tx, editor.role, "MEMORY_EDIT").await?;
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work (id,label,ai,cost,agent_id,contact_memory_item_id)
                 VALUES ($1,'Synthetic contact task',false,0,$2,$3)",
    )
    .bind(work)
    .bind(editor.agent)
    .bind(contact)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let denied = http
        .delete(&endpoint_blocked)
        .bearer_auth(&edit_token)
        .send()
        .await?;
    assert_eq!(denied.status(), StatusCode::CONFLICT);
    let memory = sqlx::query_as::<_, (Option<String>, Value)>(
        "SELECT content,metadata FROM public.memory_items WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(unsupported)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        memory,
        (
            Some("Preserve intact".to_owned()),
            json!({"document_attachments":[{"id":retained_attachment}]})
        )
    );
    assert!(attachment_file.is_file());
    sqlx::query(
        "DELETE FROM public.role_privileges WHERE role_id=$1
                 AND privilege_id IN (SELECT id FROM public.privileges WHERE code='MEMORY_EDIT')",
    )
    .bind(editor.role)
    .execute(&pool)
    .await?;
    assert_eq!(
        forget(&edit_token).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    assert!(own_file.is_file() && old_file.is_file());
    let mut tx = pool.begin().await?;
    grant(&mut tx, editor.role, "MEMORY_EDIT").await?;
    tx.commit().await?;

    let (left, right) = tokio::join!(forget(&edit_token).send(), forget(&edit_token).send());
    let (left, right) = (left?, right?);
    let (success, replay) = if left.status() == StatusCode::OK {
        (left, right)
    } else {
        (right, left)
    };
    assert_eq!(replay.status(), StatusCode::NOT_FOUND);
    let result = json_body(success, StatusCode::OK).await?;
    assert_eq!(result["forgotten_contact_item_id"], json!(contact));
    assert_eq!(result["forgotten_memories"], 3);
    assert_eq!(result["resources_deleted"], 4);
    assert_eq!(result["cleared"]["work_items"], 1);
    assert!(result["cleared"].get("tasks").is_none());
    let notice = tokio::time::timeout(Duration::from_secs(3), notices.recv()).await??;
    let notice: Value = serde_json::from_str(notice.payload())?;
    assert_eq!(notice, json!({
        "name": "memory.invalidate", "room": null, "data": {"agent_id": editor.agent}
    }));
    assert!(tokio::time::timeout(Duration::from_millis(150), notices.recv()).await.is_err());
    let policy = crate::app::realtime::POLICIES.events.iter()
        .find(|policy| policy.subject == "memory")
        .expect("Memory delivery registered");
    let owner = Actor::authenticate(&state, &HeaderMap::new(), &edit_token)
        .await
        .expect("synthetic owner token");
    let foreign = Actor::authenticate(&state, &HeaderMap::new(), &outside_token)
        .await
        .expect("synthetic foreign token");
    assert_eq!(
        (policy.allow)(&pool, &owner, "invalidate", None, &notice["data"]).await?,
        Some(json!({}))
    );
    assert_eq!(
        (policy.allow)(&pool, &foreign, "invalidate", None, &notice["data"]).await?,
        None
    );
    assert!(!managed_file.exists());
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT outcome FROM galaris_memory_runtime.storage_cleanup
             WHERE kind='retired_memory_file_purge' AND resource_ref=$1 AND status='success'"
        )
        .bind(managed_id).fetch_one(&pool).await?,
        "removed"
    );
    {
        let mut connection = pool.acquire().await?;
        assert!(
            crate::app::contact::resources::read(&mut connection, editor.agent, contact)
                .await
                .expect("forgotten Contact follows not-found semantics")
                .is_none()
        );
        let visible =
            crate::app::contact::resources::list(&mut connection, editor.agent, "", 50, 0)
                .await
                .expect("owner can list remaining Contact resources");
        assert!(
            visible
                .iter()
                .all(|row| row["memory_item_id"] != json!(contact))
        );
        assert!(
            visible
                .iter()
                .any(|row| row["memory_item_id"] == json!(blocked))
        );
    }
    assert!(!own_file.exists() && !old_file.exists());
    for protected in [shared_file, archived_file, attachment_file] {
        assert_eq!(fs::read(protected)?, b"Synthetic legacy bytes");
    }
    assert_eq!(
        sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT contact_memory_item_id FROM public.work WHERE id=$1"
        )
        .bind(work)
        .fetch_one(&pool)
        .await?,
        None
    );
    assert!(sqlx::query_scalar::<_, bool>("SELECT deleted_at IS NOT NULL AND content='' AND metadata='{}' FROM public.memory_items WHERE id=$1")
        .bind(legacy).fetch_one(&pool).await?);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.memory_revisions WHERE item_id=$1"
        )
        .bind(legacy)
        .fetch_one(&pool)
        .await?,
        0
    );
    let successes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM galaris_memory_runtime.storage_cleanup
         WHERE kind='legacy_memory_forget' AND status='success'
         AND ((resource_ref=ANY($1) AND outcome='removed')
         OR (resource_ref=ANY($2) AND outcome='retained'))",
    ).bind([own, old]).bind([shared, archived]).fetch_one(&pool).await?;
    assert_eq!(successes, 4);
    assert_eq!(
        forget(&edit_token).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM galaris_memory_runtime.storage_cleanup
             WHERE kind='legacy_memory_forget' AND resource_ref=ANY($1)"
        )
        .bind([own, old, shared, archived])
        .fetch_one(&pool)
        .await?,
        4
    );

    // A competing Document writer blocks the legacy reference fence, but
    // the already committed Contact deletion remains a successful request.
    let response = json_body(
        make_contact("Synthetic deferred contact").send().await?,
        StatusCode::CREATED,
    )
    .await?;
    let deferred_contact: Uuid = serde_json::from_value(response["memory_item_id"].clone())?;
    let deferred_ref = Uuid::new_v4();
    let deferred_file = scratch.file(deferred_ref)?;
    let mut tx = pool.begin().await?;
    sealed_note(
        &mut tx, editor.agent, Some(deferred_contact), deferred_ref, deferred_ref, None, json!({}),
    )
    .await?;
    tx.commit().await?;
    let mut writer = pool.begin().await?;
    sqlx::query("LOCK TABLE public.documents IN ROW EXCLUSIVE MODE")
        .execute(&mut *writer).await?;
    let deferred_url = format!("{endpoint}/{deferred_contact}");
    let response = json_body(
        http.delete(&deferred_url).bearer_auth(&edit_token).send().await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(response["resources_deleted"], 0);
    assert!(deferred_file.exists());
    let job: Uuid = sqlx::query_scalar(
        "SELECT id FROM galaris_memory_runtime.storage_cleanup
         WHERE kind='legacy_memory_forget' AND resource_ref=$1 AND status='pending'",
    )
    .bind(deferred_ref).fetch_one(&pool).await?;
    writer.rollback().await?;
    assert_eq!(
        crate::app::memory::process_legacy_cleanup(&pool, &scratch.0, Some(job)).await?,
        crate::app::memory::LegacyCleanup::Removed
    );
    assert!(!deferred_file.exists());
    server.abort();
    Ok(())
}
