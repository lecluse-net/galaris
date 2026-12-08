use super::*;
use crate::bridge::calendar::caldav::Change;

fn remote(uid: &str, summary: &str) -> Change {
    let content = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTART:20400101T090000Z\r\nDTEND:20400101T093000Z\r\nSUMMARY:{summary}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    );
    Change {
        href: format!("https://calendar.example.invalid/collection/{uid}.ics")
            .parse()
            .unwrap(),
        etag: Some(format!("\"{summary}\"")),
        content: Some(content.into_bytes()),
        deleted: false,
    }
}

#[test]
fn malformed_and_duplicate_resources_cannot_become_authoritative_snapshots() {
    let mut invalid = remote("invalid", "synthetic");
    invalid.content = Some(b"not an iCalendar document".to_vec());
    assert!(matches!(
        prepare(
            Changes {
                changes: vec![remote("valid", "synthetic"), invalid],
                token: None,
                full: true
            },
            chrono_tz::UTC,
            false
        ),
        Err(SyncError::Document)
    ));
    assert!(matches!(
        prepare(
            Changes {
                changes: vec![remote("same", "one"), remote("same", "two")],
                token: None,
                full: true
            },
            chrono_tz::UTC,
            false
        ),
        Err(SyncError::Document)
    ));
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_calendar_sync_preserves_pending_revisions_and_rejects_stale_leases() {
    let db = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&db)
            .await
            .unwrap(),
        "rust_test"
    );
    let key =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let code = format!("calendar-sync-{}", Uuid::new_v4().simple());
    let agent:i32=sqlx::query_scalar("WITH u AS (
          INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
        ), t AS (INSERT INTO public.titles(label,gender) VALUES($2,'N') RETURNING id)
        INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
        SELECT u.id,t.id,$2,'Synthetic','Calendar' FROM u,t RETURNING id")
        .bind(format!("{code}@example.invalid")).bind(&code).fetch_one(&db).await.unwrap();
    let feed:i32=sqlx::query_scalar("WITH s AS (
         INSERT INTO public.services(code,label,description,connection_schema,calendar_config)
         VALUES($1,'Synthetic provider','','{}','{\"settings\":{\"source_kind\":\"caldav\"},\"param_map\":{}}')
         RETURNING id
        ), c AS (
         INSERT INTO public.connections(agent_id,service_id,active) SELECT $2,s.id,true FROM s RETURNING id
        )
        INSERT INTO public.calendar_feeds(connection_id,label,source_kind,writable,url_encrypted)
        SELECT c.id,'Synthetic calendar','caldav',true,$3 FROM c RETURNING id")
        .bind(&code).bind(agent).bind(key.encrypt("https://calendar.example.invalid/collection/"))
        .fetch_one(&db).await.unwrap();
    let job = claim(&db, feed).await.unwrap().unwrap();
    assert!(claim(&db, feed).await.unwrap().is_none());
    let mut progress = Progress::default();
    let incoming = |changes, full| {
        prepare(
            Changes {
                changes,
                token: Some("synthetic-token".into()),
                full,
            },
            chrono_tz::UTC,
            false,
        )
        .unwrap()
    };
    apply(
        &db,
        &job,
        &key,
        incoming(
            vec![
                remote("pending", "initial"),
                remote("removed", "initial"),
                remote("unchanged", "initial"),
            ],
            true,
        ),
        &mut progress,
    )
    .await
    .unwrap();
    assert_eq!(progress.applied, 3);
    {
        let mut tx = db.begin().await.unwrap();
        let calendar = fence(&mut tx, &job).await.unwrap();
        let event = store::by_uid(&mut tx, feed, "pending")
            .await
            .unwrap()
            .unwrap();
        let mut updated = store::document(&mut tx, &event, &key).await.unwrap();
        updated.children[0].set(ical::Property::text("SUMMARY", "local pending edit"));
        store::save(
            &mut tx,
            &calendar,
            &key,
            Save {
                document: &updated,
                existing: Some(&event),
                contact: None,
                process: None,
                parent: None,
                actor: None,
                local: true,
                preserve_process_origin: true,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    let mut deleted = remote("removed", "initial");
    deleted.deleted = true;
    deleted.content = None;
    apply(
        &db,
        &job,
        &key,
        incoming(
            vec![remote("pending", "concurrent remote edit"), deleted],
            false,
        ),
        &mut progress,
    )
    .await
    .unwrap();
    let rows: Vec<(String,bool,bool,i32,i32)>=sqlx::query_as(
        "SELECT uid,conflict,deleted_at IS NOT NULL,revision,synced_revision FROM public.calendar_events WHERE calendar_id=$1 ORDER BY uid",
    ).bind(feed).fetch_all(&db).await.unwrap();
    assert_eq!(
        rows,
        vec![
            ("pending".into(), true, false, 2, 1),
            ("removed".into(), false, true, 2, 2),
            ("unchanged".into(), false, false, 1, 1)
        ]
    );
    sqlx::query("UPDATE public.calendar_feeds SET source_revision=source_revision+1,lease_token=NULL,lease_expires_at=NULL WHERE id=$1")
        .bind(feed).execute(&db).await.unwrap();
    assert!(matches!(
        apply(&db, &job, &key, incoming(vec![], true), &mut progress).await,
        Err(SyncError::Stale)
    ));
    let retained: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.calendar_events WHERE calendar_id=$1 AND deleted_at IS NULL",
    )
    .bind(feed)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(retained, 2);
}
