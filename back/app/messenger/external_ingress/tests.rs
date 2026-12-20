use super::*;
use crate::core::settings::Settings;

const TEXT: &str = "Prepare a synthetic list.";
static PROFILE: Value = Value::Null;

fn message(text: &str) -> ObservedText<'_> {
    ObservedText {
        remote_id: "-912:43",
        room_id: "-912",
        room_label: "Synthetic group",
        room_kind: RoomKind::Group,
        sender_id: "73",
        sender_label: "Synthetic sender",
        sender_profile: &PROFILE,
        recipient_id: "507",
        recipient_label: "Synthetic bot",
        text,
        reply_to: Some("-912:42"),
        observed_at: Utc::now(),
    }
}

#[test]
fn sender_profile_never_turns_untrusted_fields_into_local_authority() {
    assert_eq!(
        Value::Object(profile(&json!({
            "first_name":"Synthetic","is_bot":false,"language_code":7,
            "agent_id":4,"galaris_user_id":12,"private":"synthetic secret",
        }))),
        json!({"first_name":"Synthetic","is_bot":false})
    );
    assert!(matches_protocol("Messenger.Telegram", "telegram"));
    assert!(!matches_protocol("telegram-synthetic", "telegram"));
    assert!(matches!(parse_cursor(Some("-1")), Err(IngressError::Invalid)));
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL"]
async fn postgres_external_ingress_keeps_telegram_journal_and_offset_atomic_under_replay_and_revocation()
-> Result<(), Box<dyn Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let suffix = Uuid::new_v4().simple().to_string();
    sqlx::query(
        "UPDATE public.params SET value='[\"internal\",\"telegram\",\"matrix\"]'
         WHERE name='MESSENGER_ENABLED_CHANNELS'",
    )
    .execute(&mut *db)
    .await?;
    let agent = sqlx::query_scalar::<_, i32>(
        "WITH owner AS (
           INSERT INTO public.users(email,hashed_password,is_active)
           VALUES ($1,'synthetic',true) RETURNING id
         ), title AS (INSERT INTO public.titles(label,gender) VALUES ('Fixture','N') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Fixture','Telegram' FROM owner CROSS JOIN title
         RETURNING id",
    )
    .bind(format!("telegram-{suffix}@example.test"))
    .bind(format!("telegram-{suffix}"))
    .fetch_one(&mut *db)
    .await?;
    let service = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
         VALUES($1,'Synthetic Telegram','','{}','{\"service\":\"telegram\"}') RETURNING id",
    )
    .bind(format!("telegram-{suffix}"))
    .fetch_one(&mut *db)
    .await?;
    let connection = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id",
    )
    .bind(agent)
    .bind(service)
    .fetch_one(&mut *db)
    .await?;
    let scope = Scope {
        connection_id: connection,
        service_id: service,
        agent_id: agent,
        protocol: "telegram",
    };
    sqlx::query(
        "INSERT INTO public.messenger_listener_state(connection_id,platform,cursor,protocol_cursors)
         VALUES($1,'mail','mail-cursor','{\"mail\":\"mail-cursor\"}')",
    )
    .bind(connection)
    .execute(&mut *db)
    .await?;
    assert!(matches!(fetch_cursor(&mut db, scope).await, Err(IngressError::Revoked)));
    sqlx::query(
        "UPDATE public.messenger_listener_state
         SET protocol_cursors=protocol_cursors || '{\"telegram\":\"8\"}' WHERE connection_id=$1",
    )
    .bind(connection)
    .execute(&mut *db)
    .await?;
    assert!(matches!(
        bind_polling_identity(&mut db, scope, "507").await,
        Err(IngressError::Revoked)
    ));
    sqlx::query(
        "UPDATE public.messenger_listener_state
         SET protocol_cursors=protocol_cursors-'telegram' WHERE connection_id=$1",
    )
    .bind(connection)
    .execute(&mut *db)
    .await?;
    bind_polling_identity(&mut db, scope, "507").await?;
    bind_polling_identity(&mut db, scope, "507").await?;
    assert!(matches!(
        bind_polling_identity(&mut db, scope, "508").await,
        Err(IngressError::Revoked)
    ));
    assert_eq!(fetch_cursor(&mut db, scope).await?, None);

    let mut aborted = db.begin().await?;
    let staged = record(&mut aborted, scope, None, 11, Some(message(TEXT))).await?;
    assert!(staged.inserted && staged.message.is_some());
    assert_eq!(fetch_cursor(&mut aborted, scope).await?, Some(11));
    aborted.rollback().await?;
    assert_eq!(fetch_cursor(&mut db, scope).await?, None);
    assert_eq!(count_messages(&mut db, connection).await?, 0);

    let accepted = record(&mut db, scope, None, 11, Some(message(TEXT))).await?;
    assert!(accepted.inserted);
    let canonical = accepted.message.unwrap();
    assert_eq!(accepted.cursor, 11);
    let duplicate = record(&mut db, scope, Some(11), 12, Some(message("Changed replay."))).await?;
    assert!(!duplicate.inserted);
    assert_eq!(duplicate.message, Some(canonical));
    assert_eq!(duplicate.cursor, 12);
    let swapped_room = ObservedText {
        room_id: "-913",
        ..message(TEXT)
    };
    assert!(matches!(
        record(&mut db, scope, Some(12), 13, Some(swapped_room)).await,
        Err(IngressError::Invalid)
    ));
    let wrong_bot = ObservedText {
        recipient_id: "508",
        ..message(TEXT)
    };
    assert!(matches!(
        record(&mut db, scope, Some(12), 13, Some(wrong_bot)).await,
        Err(IngressError::Revoked)
    ));
    let delayed = ObservedText {
        remote_id: "-912:44",
        ..message("Earlier transport offset.")
    };
    assert!(matches!(
        record(&mut db, scope, Some(11), 15, Some(message(TEXT))).await,
        Err(IngressError::CursorMoved(Some(12)))
    ));
    let older = record(&mut db, scope, Some(12), 10, Some(delayed)).await?;
    assert_eq!(older.cursor, 12);
    assert!(older.message.is_none());
    assert_eq!(count_messages(&mut db, connection).await?, 1);
    // Fail the cursor write after the journal insert. The port's savepoint
    // makes the whole attempt abort even when the caller can keep using its tx.
    sqlx::query(
        "ALTER TABLE public.messenger_listener_state ADD CONSTRAINT fixture_cursor_failure
         CHECK(cursor IS DISTINCT FROM '1912')",
    )
    .execute(&mut *db)
    .await?;
    let update = ObservedText {
        remote_id: "-912:45",
        ..message("")
    };
    let files = [push::ReceivedFile {
        id: "synthetic-image".into(),
        name: "image.jpg".into(),
        mime: "image/jpeg".into(),
        url: None,
        size: Some(12),
        kind: "image",
    }];
    let Err(IngressError::Storage(sqlx::Error::Database(failure))) =
        record_poll(&mut db, scope, Some(12), 1912, Some((update, &files))).await
    else {
        panic!("the cursor write must fail after recording the attachment");
    };
    assert_eq!(failure.constraint(), Some("fixture_cursor_failure"));
    assert_eq!(fetch_cursor(&mut db, scope).await?, Some(12));
    assert_eq!(count_messages(&mut db, connection).await?, 1);
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM messenger_files WHERE connection_id=$1)
             OR EXISTS(SELECT FROM file_observation_repairs WHERE connection_id=$1)",
    ).bind(connection).fetch_one(&mut *db).await?);
    sqlx::query(
        "ALTER TABLE public.messenger_listener_state DROP CONSTRAINT fixture_cursor_failure",
    )
    .execute(&mut *db)
    .await?;
    let filtered = record(&mut db, scope, Some(12), 14, None).await?;
    assert_eq!(filtered.cursor, 14);
    assert!(filtered.message.is_none() && !filtered.inserted);

    let stored = sqlx::query_as::<_, (String, String, String, Option<i32>, Value)>(
        "SELECT status,text,platform,requester_user_id,metadata
         FROM public.messenger_messages WHERE id=$1",
    )
    .bind(canonical)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!((stored.0.as_str(), stored.1.as_str(), stored.2.as_str()), ("received", TEXT, "telegram"));
    assert_eq!(stored.3, None);
    assert_eq!(stored.4["recipient_agent_id"], json!(agent));
    assert_eq!(stored.4["recipient_id"], "507");
    let participants = sqlx::query_as::<_, (String, bool, Option<i32>)>(
        "SELECT identity.external_id,identity.is_ai,identity.agent_id
         FROM public.messenger_messages journal
         JOIN public.messenger_room_users room_user ON room_user.room_id=journal.messenger_room_id
         JOIN public.messenger_users identity ON identity.id=room_user.user_id
         WHERE journal.id=$1 ORDER BY identity.is_ai",
    )
    .bind(canonical)
    .fetch_all(&mut *db)
    .await?;
    assert_eq!(
        participants,
        vec![("73".to_owned(), false, None), ("507".to_owned(), true, Some(agent))]
    );
    let mail_cursor = sqlx::query_scalar::<_, String>(
        "SELECT protocol_cursors->>'mail' FROM public.messenger_listener_state WHERE connection_id=$1",
    )
    .bind(connection)
    .fetch_one(&mut *db)
    .await?;
    assert_eq!(mail_cursor, "mail-cursor");
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.work WHERE messenger_message_id=$1)
              OR EXISTS(SELECT FROM public.conversation_round_messages WHERE message_id=$1)",
        )
        .bind(canonical)
        .fetch_one(&mut *db)
        .await?
    );

    // A round reads its exact ordered input set or fails as a whole. A
    // savepoint keeps the rest of the replay and revocation fixture intact.
    let mut batch = db.begin().await?;
    let later = record(
        &mut batch, scope, Some(14), 15,
        Some(ObservedText { remote_id: "-912:46", ..message("Second observation.") }),
    ).await?.message.unwrap();
    let ids = [later, canonical];
    let inputs = input::lock_round_inputs(&mut batch, scope, &ids).await?;
    assert_eq!(inputs.iter().map(input::ExternalInput::id).collect::<Vec<_>>(), ids);
    assert!(!push::has_any_media(&mut batch, scope, &ids).await?);
    assert!(matches!(
        input::lock_round_inputs(&mut batch, scope, &[later, Uuid::new_v4()]).await,
        Err(IngressError::Revoked)
    ));
    // A provider can repeat a file ID in an album. Preserve both positions,
    // use the last descriptor, and reuse anonymous IDs only by exact slot.
    let entry = |id: &str, name: &str, size| push::ReceivedFile {
        id: id.into(),
        name: name.into(),
        mime: "image/png".into(),
        url: None,
        size,
        kind: "image",
    };
    let mut album = [
        entry("same", "first.png", Some(37)),
        entry("", "anonymous.png", Some(12)),
        entry("same", "last.png", None),
    ];
    let mut anonymous = None;
    for name in ["anonymous.png", "edited.png"] {
        album[1].name = name.to_owned();
        push::attachments(&mut batch, connection, "-912", &[(later, album.as_slice())]).await?;
        let rows: Vec<(Uuid,String,Option<i64>)> = sqlx::query_as(
            "SELECT f.id,f.name,f.size_bytes FROM public.messenger_message_files l
             JOIN public.messenger_files f ON f.id=l.file_id WHERE l.message_id=$1 ORDER BY l.position",
        ).bind(later).fetch_all(&mut *batch).await?;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], rows[2]);
        assert_eq!(rows[0].1, "last.png");
        assert_eq!(rows[0].2, Some(37));
        assert_ne!(rows[0].0, rows[1].0);
        assert_eq!(rows[1].0, *anonymous.get_or_insert(rows[1].0));
        assert_eq!(rows[1].1, name);
    }
    assert!(push::has_any_media(&mut batch, scope, &ids).await?);
    batch.rollback().await?;

    for wrong in [
        Scope { agent_id: -1, ..scope },
        Scope { service_id: -1, ..scope },
        Scope { protocol: "matrix", ..scope },
    ] {
        assert!(matches!(
            record(&mut db, wrong, Some(14), 15, None).await,
            Err(IngressError::Revoked)
        ));
    }
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *db)
        .await?;
    assert!(matches!(
        record(&mut db, scope, Some(14), 15, Some(message(TEXT))).await,
        Err(IngressError::Revoked)
    ));
    sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(connection)
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE public.agents SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(agent)
        .execute(&mut *db)
        .await?;
    assert!(matches!(
        record(&mut db, scope, Some(14), 15, None).await,
        Err(IngressError::Revoked)
    ));
    let state = listener_state(&mut db, scope).await?;
    assert_eq!(state.cursor.as_deref(), Some("14"));
    assert_eq!(state.telegram_bot.as_deref(), Some("507"));
    assert_eq!(count_messages(&mut db, connection).await?, 1);
    db.rollback().await?;
    Ok(())
}

async fn count_messages(db: &mut Tx<'_>, connection: i32) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM public.messenger_messages WHERE connection_id=$1")
        .bind(connection)
        .fetch_one(&mut **db)
        .await
}
