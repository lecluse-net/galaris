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
        INSERT INTO public.calendar_feeds(connection_id,label,source_kind,writable,url_encrypted,is_default)
        SELECT c.id,'Synthetic calendar','caldav',true,$3,true FROM c RETURNING id")
        .bind(&code).bind(agent).bind(key.encrypt("https://calendar.example.invalid/collection/"))
        .fetch_one(&db).await.unwrap();
    discovery_and_retry(&db, feed, &key).await;
    let due = upcoming(&db).await.unwrap();
    assert!(due.windows(2).all(|pair| pair[0].1 <= pair[1].1));
    assert!(due.len() == 20 || due.contains(&(feed, 0)));
    // A worker disappears with a live lease. A manual request made while
    // it was offline must become eligible at expiry, without an early fetch.
    let abandoned = claim(&db, feed).await.unwrap().unwrap();
    sqlx::query(
        "UPDATE calendar_feeds SET next_sync_at=NULL,lease_expires_at=now()+interval '2 minutes'
         WHERE id=$1 AND lease_token=$2",
    ).bind(feed).bind(abandoned.lease).execute(&db).await.unwrap();
    let waiting = upcoming(&db).await.unwrap();
    assert!(waiting.len() == 20 || waiting.iter().any(|(id, delay)|
        *id == feed && (30_000..=120_000).contains(delay)));
    assert!(claim(&db, feed).await.unwrap().is_none());
    sqlx::query("UPDATE calendar_feeds SET lease_expires_at=now()-interval '1 second' WHERE id=$1")
        .bind(feed).execute(&db).await.unwrap();
    let job = claim(&db, feed).await.unwrap().unwrap();
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT state='interrupted' AND error_category='LeaseExpired'
         FROM calendar_sync_runs WHERE id=$1",
    ).bind(abandoned.run).fetch_one(&db).await.unwrap());
    assert!(claim(&db, feed).await.unwrap().is_none());
    let mut progress = Progress::default();
    let url = Url::parse("https://calendar.example.invalid/collection/incoming.ics").unwrap();
    let dav = Provider::new("caldav", Authorization::Bearer("synthetic-token"), &crate::CALENDAR_TEST_CODEC).unwrap();
    progress.stage(&db, &job, "read").await.unwrap();
    transport::fixture::exercise(
        |request| {
            assert_eq!(
                request.headers()[header::AUTHORIZATION],
                "Bearer synthetic-token"
            );
            transport::fixture::reply(200, "snapshot")
        },
        async {
            let response = progress
                .observe(&db, &job, dav.fetch(&url))
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(response.content, b"snapshot");
        },
    )
    .await;
    let progress_row: serde_json::Value = sqlx::query_scalar(
        "SELECT progress FROM public.calendar_sync_runs WHERE id=$1 AND state='running'",
    )
    .bind(job.run)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(progress_row["steps"][0]["stage"], "read");
    assert_eq!(progress_row["network_phase"], "receiving");
    assert_eq!(progress_row["transfer_completed"], 8);
    assert_eq!(progress_row["http_requests"], 1);
    assert_eq!(progress_row["last_http_status"], 200);
    assert_eq!(progress_row["bytes_received"], 8);
    assert!(!progress_row.to_string().contains("synthetic-token"));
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
    let edit = async |uid: &str| {
        let mut tx = db.begin().await.unwrap();
        let calendar = fence(&mut tx, &job).await.unwrap();
        let event = store::by_uid(&mut tx, feed, uid).await.unwrap().unwrap();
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
                scheduled_by_agent: false,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    };
    edit("pending").await;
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
    edit("unchanged").await;
    let base = Url::parse("https://calendar.example.invalid/collection/").unwrap();
    let different = String::from_utf8(
        remote("unchanged", "provider rewrote the event")
            .content
            .unwrap(),
    )
    .unwrap();
    let received = different.len();
    let mut replied = false;
    progress.stage(&db, &job, "push").await.unwrap();
    transport::fixture::exercise(
        move |request| {
            assert_eq!(request.url().path(), "/collection/unchanged.ics");
            let mut response = if std::mem::replace(&mut replied, true) {
                assert_eq!(request.method(), Method::GET);
                transport::fixture::reply(200, different.clone())
            } else {
                assert_eq!(request.method(), Method::PUT);
                assert_eq!(request.headers()[header::IF_MATCH], r#""initial""#);
                transport::fixture::reply(201, "")
            };
            response
                .headers_mut()
                .insert(header::ETAG, HeaderValue::from_static(r#""ack""#));
            response
        },
        async {
            push(&db, &job, &key, &dav, &base, &mut progress)
                .await
                .unwrap();
        },
    )
    .await;
    let stored:(String,String,i32,i32,bool,String) = sqlx::query_as(
        "SELECT e.content_encrypted,e.remote_content_encrypted,e.revision,e.synced_revision,e.conflict,s.state
         FROM public.calendar_events e JOIN public.calendar_sync_operations s ON s.event_id=e.id
         WHERE e.calendar_id=$1 AND e.uid='unchanged' AND s.revision=e.revision"
    ).bind(feed).fetch_one(&db).await.unwrap();
    assert!(
        decrypt(stored.0, Some(&key))
            .unwrap()
            .contains("local pending edit")
    );
    assert!(
        decrypt(stored.1, Some(&key))
            .unwrap()
            .contains("provider rewrote the event")
    );
    assert_eq!(
        (stored.2, stored.3, stored.4, stored.5),
        (2, 1, true, "conflict".into())
    );
    // A provider can converge to the local edit, then replay the same snapshot.
    let mut previous = None;
    for _ in 0..2 {
        let agreed = incoming(vec![remote("unchanged", "local pending edit")], false);
        apply(&db, &job, &key, agreed, &mut progress).await.unwrap();
        let version: String = sqlx::query_scalar(
            "SELECT xmin::text FROM public.calendar_events WHERE calendar_id=$1 AND uid='unchanged'",
        ).bind(feed).fetch_one(&db).await.unwrap();
        if let Some(first) = previous.replace(version.clone()) {
            assert_eq!(version, first, "provider replay must not rewrite the event");
        }
    }
    let resolved: bool = sqlx::query_scalar(
        "SELECT NOT conflict AND revision=2 AND synced_revision=2 FROM public.calendar_events
         WHERE calendar_id=$1 AND uid='unchanged'",
    )
    .bind(feed)
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(resolved);
    let mut tx = db.begin().await.unwrap();
    authorization_changed(&mut tx, job.source.connection_id).await.unwrap();
    tx.commit().await.unwrap();
    transport::fixture::exercise(
        |_| panic!("a lost lease must prevent the provider call"),
        async {
            assert!(matches!(
                progress.observe(&db, &job, dav.fetch(&url)).await,
                Err(SyncError::Stale)
            ));
        },
    )
    .await;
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
    record(&db, &job, SyncError::Stale, &progress)
        .await
        .unwrap();
    let terminal: serde_json::Value = sqlx::query_scalar(
        "SELECT progress FROM public.calendar_sync_runs WHERE id=$1 AND state='interrupted'",
    )
    .bind(job.run)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(terminal["http_requests"], 3);
    assert_eq!(terminal["bytes_received"], 8 + received);
    assert!(terminal["bytes_sent"].as_u64().unwrap() > 0);
    for transient in [
        "steps",
        "network_phase",
        "transfer_completed",
        "transfer_total",
    ] {
        assert!(terminal.get(transient).is_none());
    }

    // The same provider may also belong to a user. Discovering additional
    // calendars must not enable scheduled agent work for that account.
    let personal: i32 = sqlx::query_scalar(
        "WITH account AS (
            INSERT INTO connections(user_id,service_id,active)
            SELECT a.user_id,c.service_id,true FROM calendar_feeds f
            JOIN connections c ON c.id=f.connection_id JOIN agents a ON a.id=c.agent_id
            WHERE f.id=$1 RETURNING id
         ) INSERT INTO calendar_feeds(connection_id,label,source_kind,writable,url_encrypted,is_default,actions_enabled)
           SELECT id,'Personal provider','caldav',true,$2,true,false FROM account RETURNING id",
    )
    .bind(feed)
    .bind(key.encrypt("https://calendar.example.invalid/collection/"))
    .fetch_one(&db).await.unwrap();
    discovery_and_retry(&db, personal, &key).await;
    let user_job = claim(&db, personal).await.unwrap().unwrap();
    let mut progress = Progress::default();
    let snapshot = incoming(vec![remote("appointment", "Private appointment")], true);
    apply(&db, &user_job, &key, snapshot, &mut progress).await.unwrap();
    assert_eq!(progress.applied, 1);
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM calendar_triggers WHERE calendar_id=$1)",
    ).bind(personal).fetch_one(&db).await.unwrap());
}

async fn discovery_and_retry(db: &PgPool, feed: i32, key: &Encryption) {
    let failed = claim(db, feed).await.unwrap().unwrap();
    let mut progress = Progress::default();
    transport::fixture::exercise(
        |_| transport::fixture::reply(503, "Synthetic outage"),
        async {
            let error = synchronize(db, &failed, key, &mut progress).await.unwrap_err();
            assert!(matches!(error, SyncError::Provider));
            record(db, &failed, error, &progress).await.unwrap();
            record(db, &failed, SyncError::Provider, &progress).await.unwrap();
        },
    )
    .await;
    let due = async || {
        sqlx::query("UPDATE calendar_feeds SET next_sync_at=NULL WHERE id=$1")
            .bind(feed)
            .execute(db)
            .await
            .unwrap();
    };
    due().await;
    let retry = claim(db, feed).await.unwrap().unwrap();
    transport::fixture::exercise(
        |request| {
            let body = match request.method().as_str() {
                "PROPFIND" => ["collection", "sibling", "third"].map(|name| format!(
                    "<d:response><d:href>/{name}/</d:href><d:propstat><d:prop>
                     <d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
                     <d:displayname>{name}</d:displayname>
                     <d:current-user-privilege-set><d:privilege><d:write/></d:privilege></d:current-user-privilege-set>
                     </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                )).concat(),
                "REPORT" => "<d:sync-token>initial</d:sync-token>".to_owned(),
                method => panic!("Unexpected calendar request {method}"),
            };
            transport::fixture::reply(207, format!(
                r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">{body}</d:multistatus>"#
            ))
        },
        async {
            synchronize(db, &retry, key, &mut Progress::default()).await.unwrap();
        },
    )
    .await;
    let outcome: (String, String, i64) = sqlx::query_as(
        "SELECT a.state,b.state,(SELECT count(*) FROM calendar_feeds WHERE connection_id=$3)
         FROM calendar_sync_runs a,calendar_sync_runs b WHERE a.id=$1 AND b.id=$2",
    )
    .bind(failed.run)
    .bind(retry.run)
    .bind(retry.source.connection_id)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(outcome, ("error".into(), "success".into(), 3));
    let enabled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM calendar_feeds WHERE connection_id=$1 AND actions_enabled",
    ).bind(retry.source.connection_id).fetch_one(db).await.unwrap();
    assert_eq!(enabled, if retry.source.agent_id.is_some() { 3 } else { 0 });
    due().await;
}
