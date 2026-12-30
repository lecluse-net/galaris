use chrono::Utc;
use serde_json::{Value, json};

use super::*;

async fn prepare_cleanup_fixture(
    pool: &sqlx::PgPool,
) -> Result<(), crate::core::dbadmin::DbAdminError> {
    let mut tx = pool.begin().await?;
    (crate::app::memory::cleanup_journal::STORAGE_CLEANUP.apply)(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_cleanup_grace_starts_at_enqueue_not_transaction_start()
-> Result<(), Box<dyn std::error::Error>> {
    use super::super::cleanup_journal::{LEGACY, acknowledge, claim, enqueue};

    let settings = Settings::from_env()?;
    assert_eq!((&*settings.app_env, &*settings.database.name), ("test", "rust_test"));
    let pool = database::pool(&settings.database);
    prepare_cleanup_fixture(&pool).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_sleep(2.2)").execute(&mut *tx).await?;
    let resource = Uuid::new_v4();
    let jobs = enqueue(&mut tx, LEGACY, &[resource, resource]).await?;
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0], jobs[1]);
    let id = jobs[0];
    sqlx::query(
        "UPDATE galaris_memory_runtime.storage_cleanup SET available_at='2000-01-01' WHERE id=$1",
    )
    .bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    let mut probe = pool.begin().await?;
    let background = claim(&mut *probe, LEGACY, None).await?;
    assert!(background.is_none_or(|job| job.id != id));
    probe.rollback().await?;
    let request = claim(&pool, LEGACY, Some(id)).await?.expect("request-specific claim");
    let mut concurrent = pool.begin().await?;
    let other = Uuid::new_v4();
    let batch = enqueue(&mut concurrent, LEGACY, &[other, resource, other]).await?;
    assert_eq!(batch[0], batch[2]);
    assert_eq!(batch[1], id);
    assert!(claim(&mut *concurrent, LEGACY, Some(id)).await?.is_none());
    concurrent.rollback().await?;
    acknowledge(&pool, request, "retained", None).await?;
    Ok(())
}
use crate::{
    app::memory::{
        contact_projection::{ContactProjection, sync_contact_projection},
        items::{self, Draft},
        router::tests::seed_agent,
    },
    core::{database, settings::Settings, user::Profile},
};

#[cfg(target_os = "linux")]
mod legacy_native;
#[cfg(target_os = "linux")]
pub(in crate::app::memory) use legacy_native::verify_storage;
#[cfg(target_os = "linux")]
mod managed_files;

async fn role(
    db: &mut PgConnection,
    user: i32,
    codes: &[&str],
    default: bool,
) -> Result<i32, sqlx::Error> {
    let role = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("forget-{}", Uuid::new_v4().simple()))
        .fetch_one(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(codes)
    .execute(&mut *db)
    .await?;
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,$3)")
        .bind(user)
        .bind(role)
        .bind(default)
        .execute(db)
        .await?;
    Ok(role)
}

fn actor(id: i32, email: String, role: i32) -> Actor {
    Actor {
        user: Profile {
            id,
            email,
            display_name: None,
            language: None,
            document_open_mode: "inline".into(),
            document_library_mode: "default".into(),
            is_active: true,
            invitation_pending: false,
            avatar_url: None,
            created_at: Utc::now(),
        },
        role_id: Some(role),
        web_session: true,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    }
}

fn draft(text: &str) -> Draft {
    Draft {
        html: format!("<p>{text}</p>"),
        visible: text.to_owned(),
        temporal: None,
        keywords: Some(vec!["Exemple".to_owned()]),
        fields: Default::default(),
    }
}

async fn seal(
    db: &mut PgConnection,
    agent: i32,
    contact: Uuid,
    item: Uuid,
    source: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.memory_contact_items
            (id,owner_agent_id,contact_item_id,item_id,source_kind,source_ref)
         VALUES (gen_random_uuid(),$1,$2,$3,'conversation_round',$4)",
    )
    .bind(agent)
    .bind(contact)
    .bind(item)
    .bind(source)
    .execute(db)
    .await?;
    Ok(())
}

async fn must_not_clear(_: &mut PgConnection, _: i32, _: Uuid) -> Result<(), sqlx::Error> {
    panic!("a denied, protected, or already forgotten contact must never invoke its source owner");
}

async fn refs(db: &mut PgConnection, agent: i32, contact: Uuid) -> Result<u64, sqlx::Error> {
    sqlx::query("UPDATE contact_forget_fixture SET contact=NULL WHERE agent=$1 AND contact=$2")
        .bind(agent)
        .bind(contact)
        .execute(db)
        .await
        .map(|result| result.rows_affected())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_contact_forget_only_erases_sealed_notes_and_rolls_back_atomically()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (foreign, outsider, outsider_email) = seed_agent(&mut tx).await?;
    let contact_only = role(&mut tx, owner, &["CONTACT_EDIT"], true).await?;
    let both = role(&mut tx, owner, &["CONTACT_EDIT", "MEMORY_EDIT"], false).await?;
    let foreign_both = role(&mut tx, outsider, &["CONTACT_EDIT", "MEMORY_EDIT"], true).await?;
    let denied = actor(owner, email.clone(), contact_only);
    let editor = actor(owner, email, both);
    let outsider = actor(outsider, outsider_email, foreign_both);

    let contact = Uuid::new_v4();
    let contact_source = format!("fixture-contact:{contact}");
    sync_contact_projection(
        &mut tx,
        ContactProjection {
            user: None,
            agent,
            id: contact,
            source_ref: &contact_source,
            title: "Contact synthétique".into(),
            metadata: json!({"display_name":"Contact synthétique"}),
            html: "Contact synthétique".into(),
            keywords: Vec::new(),
        },
        true,
    )
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_contact_identities
          (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id)
         VALUES (gen_random_uuid(),$1,$2,'messenger','fixture','synthetic-contact')",
    )
    .bind(agent)
    .bind(contact)
    .execute(&mut *tx)
    .await?;

    let initial = draft("L'équipe choisit la première variante.");
    let current = draft("L'équipe choisit la variante finale.");
    let distinct = draft("Un autre souvenir scellé.");
    let nearby = draft("Ce souvenir voisin doit rester intact.");
    let direct = items::create(&mut tx, agent, owner, &initial, false).await?;
    items::manual_acquisition(&mut tx, direct, agent, &initial, "Exemple", false, false, None).await?;
    let head = items::head(&mut tx, direct, Some(agent), true)
        .await?
        .unwrap();
    items::replace(&mut tx, &head, owner, Some(agent), &current).await?;
    let topic_only = items::create(&mut tx, agent, owner, &distinct, false).await?;
    let unrelated = items::create(&mut tx, agent, owner, &nearby, false).await?;
    let alien = items::create(&mut tx, foreign, outsider.user.id, &nearby, false).await?;
    let direct_source = format!("conversation_round:{}:fixture", Uuid::new_v4());
    let topic_source = format!("conversation_round:{}:topic", Uuid::new_v4());
    seal(&mut tx, agent, contact, direct, &direct_source).await?;
    seal(&mut tx, agent, contact, alien, "fixture:foreign").await?;

    let topic = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items
            (id,resource_id,source_managed,managed_source_kind,managed_source_ref,read_only,content_hash)
         VALUES ($1,'',$2,'topic',$3,true,$4)",
    )
    .bind(topic)
    .bind(true)
    .bind(format!("topic:{topic}"))
    .bind(digest(""))
    .execute(&mut *tx)
    .await?;
    let scope: Uuid = sqlx::query_scalar(
        "INSERT INTO public.memory_topic_contact_scopes
            (id,owner_agent_id,topic_item_id,contact_item_id)
         VALUES (gen_random_uuid(),$1,$2,$3) RETURNING id",
    )
    .bind(agent)
    .bind(topic)
    .bind(contact)
    .fetch_one(&mut *tx)
    .await?;
    for (item, reference) in [
        (direct, direct_source.as_str()),
        (topic_only, topic_source.as_str()),
    ] {
        sqlx::query(
            "INSERT INTO public.memory_topic_contact_items(id,scope_id,item_id,source_kind,source_ref)
             VALUES(gen_random_uuid(),$1,$2,'conversation_round',$3)",
        )
        .bind(scope)
        .bind(item)
        .bind(reference)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type)
         VALUES(gen_random_uuid(),$1,$2,'related')",
    )
    .bind(contact)
    .bind(unrelated)
    .execute(&mut *tx)
    .await?;

    assert!(matches!(
        forget_contact_memories(&mut tx, &denied, contact, must_not_clear).await,
        Err(ContactForgetError::Forbidden)
    ));
    assert!(matches!(
        forget_contact_memories(&mut tx, &outsider, contact, must_not_clear).await,
        Err(ContactForgetError::NotFound)
    ));
    assert!(matches!(
        forget_contact_memories(&mut tx, &editor, contact, must_not_clear).await,
        Err(ContactForgetError::Conflict)
    ));
    sqlx::query("DELETE FROM public.memory_contact_items WHERE item_id=$1")
        .bind(alien)
        .execute(&mut *tx)
        .await?;
    for protected in [true, false] {
        sqlx::query("UPDATE public.memory_items SET deletion_protected=$2 WHERE id=$1")
            .bind(topic_only)
            .bind(protected)
            .execute(&mut *tx)
            .await?;
        if protected {
            assert!(matches!(
                forget_contact_memories(&mut tx, &editor, contact, must_not_clear).await,
                Err(ContactForgetError::Conflict)
            ));
        }
    }
    sqlx::query("UPDATE public.memory_revisions SET provider_code='fixture_external' WHERE item_id=$1 AND revision=1")
        .bind(direct)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        forget_contact_memories(&mut tx, &editor, contact, must_not_clear).await,
        Err(ContactForgetError::UnsupportedStorage)
    ));
    sqlx::query(
        "UPDATE public.memory_revisions SET provider_code='native' WHERE item_id=$1 AND revision=1",
    )
    .bind(direct)
    .execute(&mut *tx)
    .await?;

    sqlx::query("CREATE TEMP TABLE contact_forget_fixture (agent integer,contact uuid)")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO contact_forget_fixture VALUES ($1,$2)")
        .bind(agent)
        .bind(contact)
        .execute(&mut *tx)
        .await?;
    // Fail at the last destructive write, after the reference callback and
    // after scrubbing every eligible note. Recover within the outer transaction.
    sqlx::query(
        "CREATE FUNCTION pg_temp.reject_contact_forget() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           IF OLD.id::text=TG_ARGV[0] THEN RAISE EXCEPTION 'synthetic purge failure'; END IF;
           RETURN OLD;
         END $$",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TRIGGER reject_contact_forget BEFORE DELETE ON public.memory_items
         FOR EACH ROW EXECUTE FUNCTION pg_temp.reject_contact_forget('{contact}')",
    )))
    .execute(&mut *tx)
    .await?;
    assert!(matches!(
        forget_contact_memories(&mut tx, &editor, contact, refs).await,
        Err(ContactForgetError::Database(_))
    ));
    sqlx::query("DROP TRIGGER reject_contact_forget ON public.memory_items")
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>("SELECT contact FROM contact_forget_fixture")
            .fetch_one(&mut *tx)
            .await?,
        contact
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT content FROM public.memory_revisions WHERE item_id=$1 AND revision=1",
        )
        .bind(direct)
        .fetch_one(&mut *tx)
        .await?,
        initial.html
    );
    let old_receipt: (String, String) = sqlx::query_as(
        "SELECT status,content FROM public.memory_candidates WHERE target_item_id=$1",
    )
    .bind(direct)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(old_receipt, ("accepted".to_owned(), initial.html.clone()));

    let forgotten = forget_contact_memories(&mut tx, &editor, contact, refs).await?;
    assert_eq!(
        (
            forgotten.forgotten_memories,
            forgotten.resources_deleted,
            forgotten.cleared
        ),
        (2, 3, 1)
    );
    tx.commit().await?;

    let mut tx = pool.begin().await?;
    assert!(matches!(
        forget_contact_memories(&mut tx, &editor, contact, must_not_clear).await,
        Err(ContactForgetError::NotFound)
    ));
    let hermetic: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.memory_items WHERE id=$1),
           (SELECT count(*) FROM public.memory_items WHERE id=ANY($2)
                  AND deleted_at IS NOT NULL AND resource_id='forgotten' AND content='' AND metadata='{}'),
           (SELECT count(*) FROM public.memory_revisions WHERE item_id=$1 OR item_id=ANY($2)),
           (SELECT count(*) FROM public.memory_contact_identities WHERE contact_item_id=$1),
           (SELECT count(*) FROM public.memory_automation_jobs WHERE kind='semantic_index'
              AND payload->>'item_id'=ANY($3))",
    )
    .bind(contact)
    .bind([direct,topic_only].as_slice())
    .bind([contact,direct,topic_only].map(|id| id.to_string()).as_slice())
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(hermetic, (0, 2, 0, 0, 0));
    let receipts: Vec<(Uuid, String, Value)> = sqlx::query_as(
        "SELECT target_item_id,source_ref,metadata FROM public.memory_candidates
         WHERE target_item_id=ANY($1) AND deleted_at IS NULL AND status='rejected'
           AND title='Forgotten memory' AND content='[forgotten]' AND keywords='[]'",
    )
    .bind([direct, topic_only].as_slice())
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(receipts.len(), 3);
    for (item, source, hash) in [
        (direct, direct_source, digest(&current.html)),
        (topic_only, topic_source, digest(&distinct.html)),
    ] {
        assert!(receipts.iter().any(|(id, reference, metadata)| *id == item
            && *reference == source
            && *metadata == json!({"forget_kind":"explicit","forgotten_content_hash":hash})));
    }
    for id in [unrelated, alien] {
        let body: (String, String) = sqlx::query_as(
            "SELECT m.content,r.content FROM public.memory_items m JOIN public.memory_revisions r
              ON m.id=r.item_id WHERE m.id=$1 AND m.deleted_at IS NULL AND m.revision=1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(body, (nearby.html.clone(), nearby.html.clone()));
    }
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_data_retention_respects_url_boundaries_and_rollback()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(
        (&*settings.app_env, &*settings.database.name),
        ("test", "rust_test")
    );
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, user, _) = seed_agent(&mut tx).await?;
    let data = format!("data://{}", Uuid::new_v4());
    let child = format!("{data}/attachments/{}", Uuid::new_v4());
    let sibling = format!("{data}-new");
    let (only, alternate, neighbor, document) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let second = Uuid::new_v4();
    for (node, url) in [
        (only, &child),
        (second, &child),
        (alternate, &data),
        (neighbor, &sibling),
        (document, &data),
    ] {
        sqlx::query(
            "INSERT INTO memory_items
            (id,owner_agent_id,resource_id,content_hash,content,primary_url,node_kind)
            VALUES($1,$2,gen_random_uuid()::text,$3,'Example',$4,$5)",
        )
        .bind(node)
        .bind(agent)
        .bind(digest("Example"))
        .bind(url)
        .bind(if node == document {
            "document"
        } else {
            "memory"
        })
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO memory_urls(id,memory_node_id,url) VALUES(gen_random_uuid(),$1,$2)",
        )
        .bind(node)
        .bind(url)
        .execute(&mut *tx)
        .await?;
    }
    super::super::projection::snapshot_revision(&mut tx, only, None).await?;
    super::super::projection::snapshot_revision(&mut tx, second, None).await?;
    let mut stale = tx.begin().await?;
    let before = PersonalTarget::inspect(&mut stale, only).await?.unwrap();
    sqlx::query("UPDATE memory_items SET lock_version=lock_version+1 WHERE id=$1")
        .bind(only)
        .execute(&mut *stale)
        .await?;
    assert!(before.forget(&mut stale, user, false).await?.is_none());
    stale.rollback().await?;
    sqlx::query(
        "INSERT INTO memory_urls(id,memory_node_id,url)
        VALUES(gen_random_uuid(),$1,'console://z'),(gen_random_uuid(),$1,'console://a')",
    )
    .bind(alternate)
    .execute(&mut *tx)
    .await?;
    let targets = std::slice::from_ref(&data);
    let mut attempt = tx.begin().await?;
    forget_resource_memories(&mut attempt, targets, true, user).await?;
    assert!(sqlx::query_scalar::<_,bool>("SELECT deleted_at IS NOT NULL AND content=''
        AND NOT EXISTS(SELECT FROM memory_revisions WHERE item_id=$1) FROM memory_items WHERE id=$1")
        .bind(only).fetch_one(&mut *attempt).await?);
    attempt.rollback().await?;
    forget_resource_memories(&mut tx, targets, false, user).await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT deleted_at IS NULL AND content='Example'
        AND EXISTS(SELECT FROM memory_revisions WHERE item_id=$1) FROM memory_items WHERE id=$1"
        )
        .bind(only)
        .fetch_one(&mut *tx)
        .await?
    );
    forget_resource_memories(&mut tx, targets, true, user).await?;
    let cleared: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memory_items m WHERE m.id=ANY($1) AND deleted_by=$2
         AND content='' AND deleted_at IS NOT NULL AND primary_url IS NULL
         AND NOT EXISTS(SELECT FROM memory_revisions r WHERE r.item_id=m.id)",
    )
    .bind(&[only, second][..])
    .bind(user)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(cleared, 2);
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT primary_url FROM memory_items
        WHERE id=$1 AND deleted_at IS NULL"
        )
        .bind(alternate)
        .fetch_one(&mut *tx)
        .await?,
        "console://a"
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM memory_items
        WHERE id IN ($1,$2) AND deleted_at IS NULL AND content='Example' AND primary_url IS NOT NULL")
        .bind(neighbor).bind(document).fetch_one(&mut *tx).await?,2);
    assert!(
        forget_resource_memories(&mut tx, &["console://a".to_owned()], true, user)
            .await
            .is_err()
    );
    tx.rollback().await?;
    Ok(())
}
