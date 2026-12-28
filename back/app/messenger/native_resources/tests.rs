use super::*;
use sqlx::Acquire;
use crate::{app::messenger::native_room, core::settings::Settings};

#[test]
fn chat_image_execution_escapes_only_the_room_locator_in_the_envelope() {
    let room = Uuid::new_v4();
    let file_id = Uuid::new_v4();
    let image = |uri| native_input::ConversationImage {
        message_id: Uuid::new_v4(),
        uri,
        binding: native_input::ImageBinding { file_id, role_id: 1 },
    };
    for (locator, encoded) in [
        ("chat:direct:12:34".to_owned(), "chat%3Adirect%3A12%3A34".to_owned()),
        (format!("chat:direct:12:34:{room}"), format!("chat%3Adirect%3A12%3A34%3A{room}")),
    ] {
        let uri = format!("chat://{locator}/{file_id}");
        let bound = image(uri.clone());
        let envelope = bound.execution_uri();
        assert_eq!(envelope, format!("chat://{encoded}/{file_id}"));
        assert!(attachment_reference(&envelope).is_none());
        assert_eq!(bound.uri, uri);
    }
    for uri in [
        format!("chat://{room}/{file_id}"),
        format!("document://{room}/attachments/{file_id}"),
    ] {
        assert_eq!(image(uri.clone()).execution_uri(), uri);
    }
}

#[test]
fn native_chat_attachment_accepts_the_published_canonical_reference() {
    let locator = "chat:direct:12:34:6c9d7582-4c0d-4c81-a1de-dfb2ba74cfe5";
    let attachment = "f552cbc0-9c2a-486f-a07a-2db1bc0c99e2";
    let uri = format!("chat://{locator}/{attachment}");
    assert_eq!(
        attachment_reference(&uri),
        Some((locator, Uuid::parse_str(attachment).unwrap()))
    );
    for alias in [
        uri.to_uppercase(),
        format!("chat://{locator}/{}", attachment.to_uppercase()),
        format!("chat://{locator}/{attachment}/"),
        format!("chat://{locator}/../{attachment}"),
        format!("chat://{locator}/preview.png"),
        format!("chat://{}/{attachment}", locator.replace(':', "%3A")),
    ] {
        assert!(attachment_reference(&alias).is_none());
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_image_resolution_holds_the_published_source_and_current_grants()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let unique = Uuid::new_v4().simple().to_string();
    let (agent, requester): (i32, i32) = sqlx::query_as(
        "WITH owner AS (
           INSERT INTO public.users (email, hashed_password, is_active)
           VALUES ($1,'synthetic',true) RETURNING id
         ), title AS (INSERT INTO public.titles (label, gender) VALUES ('Fixture','N') RETURNING id)
         INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Fixture','Image' FROM owner CROSS JOIN title
         RETURNING id,user_id",
    )
    .bind(format!("image-{unique}@example.invalid"))
    .bind(format!("image-{unique}"))
    .fetch_one(&mut *db)
    .await?;
    let other_manager: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("other-{unique}@example.invalid"))
    .fetch_one(&mut *db)
    .await?;
    let roles: Vec<i32> =
        sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1), ($2) RETURNING id")
            .bind(format!("img-read-{unique}"))
            .bind(format!("img-admin-{unique}"))
            .fetch_all(&mut *db)
            .await?;
    let [reader, admin] = roles[..] else {
        panic!("two fixture roles are required");
    };
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default)
         VALUES ($1,$2,true), ($1,$3,false), ($4,$2,true)",
    )
    .bind(requester)
    .bind(reader)
    .bind(admin)
    .bind(other_manager)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1,id FROM public.privileges WHERE code IN ('FILE_ACCESS','CHAT_SEND')
         UNION ALL SELECT $2,id FROM public.privileges WHERE code IN ('AGENT_MANAGE_ALL','CHAT_SEND')",
    )
    .bind(reader)
    .bind(admin)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.services (code,label,description,connection_schema) VALUES ('chat','Chat','','{}')
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(&mut *db)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *db)
    .await?;
    let direct = native_room::lock_connection(&mut db, agent).await?.unwrap();
    let room = direct
        .create(&mut db, requester, None, None, true)
        .await?
        .unwrap();
    let owner = native_room::personal_room(&mut db, direct.service_id(), connection, requester).await?;
    assert_eq!(owner.map(|(id, _)| id), Some(room));
    let other = direct
        .create(&mut db, requester, None, None, true)
        .await?
        .unwrap();
    assert!(native_room::personal_room(&mut db, direct.service_id(), connection, requester)
        .await?.is_none());
    // The agent-facing list must apply the same exact direct membership
    // check to each room, even when only one participant was removed.
    let mut partial = db.begin().await?;
    sqlx::query("DELETE FROM public.messenger_room_users WHERE room_id=$1 AND role='member'")
        .bind(other)
        .execute(&mut *partial)
        .await?;
    let catalogue = crate::app::messenger::native_history::tools::call(
        &mut partial, agent, requester, connection, serde_json::json!({}), false,
    ).await?;
    assert_eq!(catalogue["count"], 1);
    assert_eq!(catalogue["rooms"][0]["id"], room.to_string());
    partial.rollback().await?;
    let target = native_input::lock_target(&mut db, room, requester)
        .await?
        .unwrap();
    let image = Uuid::new_v4();
    let audio = Uuid::new_v4();
    let uri = target.file_uri(image);
    let audio_uri = target.file_uri(audio);
    let message = native_input::insert(
        &mut db,
        &target,
        &native_input::TextInput {
            client_id: Uuid::new_v4(),
            text: "Synthetic attachment",
            format: None,
            expected_deep: None,
            reply: None,
            language: "en",
            resource_uris: &[audio_uri.clone(), uri.clone()],
            displayed_repository: None,
            project_task_id: None,
            context_hash: None,
            context_service: None,
        },
        None,
    )
    .await?
    .unwrap();
    sqlx::query(
        "INSERT INTO public.files (id,name,media_type,size_bytes,sha256,backend,storage_key)
         VALUES ($1,'synthetic.png','image/png',80,repeat('0',64),'disk',$2),
                ($3,'synthetic.ogg','audio/ogg',23,repeat('1',64),'disk',$4)",
    )
    .bind(image)
    .bind(format!("unopened-{image}"))
    .bind(audio)
    .bind(format!("unopened-{audio}"))
    .execute(&mut *db)
    .await?;
    assert_eq!(uri, format!("chat://chat:direct:{agent}:{requester}:{room}/{image}"));
    let other_uri = format!("chat://chat:direct:{agent}:{requester}:{other}/{image}");
    let mut broken = db.begin().await?;
    assert!(native_input::publish_post(
        &mut broken, &target, message, None, None, &[image, Uuid::new_v4()], &[], None,
    ).await.is_err());
    broken.rollback().await?;
    // Neither the first file nor its alias was retained from the rejected pair.
    let attempt = Uuid::new_v4();
    native_input::publish_post(&mut db, &target, message, None,
        Some(serde_json::json!([{},{}])), &[audio, image], &[], Some((attempt, reader))).await?;
    let linked: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT f.id,f.kind FROM public.messenger_message_files l
         JOIN public.messenger_files f ON f.id=l.file_id WHERE l.message_id=$1 ORDER BY l.position",
    )
    .bind(message)
    .fetch_all(&mut *db)
    .await?;
    assert_eq!(linked, [(audio, "audio".to_owned()), (image, "image".to_owned())]);
    crate::core::storage::add_alias(&mut db, image, &other_uri).await?;
    {
        let mut reply = db.begin().await?;
        let round = Uuid::new_v4();
        sqlx::query("WITH r AS (
            INSERT INTO public.conversation_rounds(id,room_id,requester_user_id,language,status)
            VALUES($1,$2,$3,'en','COMPLETED') RETURNING id)
            INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
            SELECT id,$4,'input',1 FROM r")
            .bind(round).bind(room).bind(requester).bind(message).execute(&mut *reply).await?;
        let participant = crate::app::messenger::process_choices::Participant::lock(
            &mut reply, agent, requester, room,
        ).await?;
        assert_eq!(participant.reply_media(&mut reply, round, attempt, &uri).await?.as_deref(), Some("image/png"));
        assert_eq!(participant.reply_media(&mut reply, round, attempt, &audio_uri).await?.as_deref(), Some("audio/ogg"));
        for (turn, request, resource) in [
            (Uuid::new_v4(), attempt, &uri),
            (round, Uuid::new_v4(), &uri),
            (round, attempt, &other_uri),
        ] {
            assert!(participant.reply_media(&mut reply, turn, request, resource).await?.is_none());
        }
        sqlx::query("DELETE FROM public.assignments WHERE user_id=$1 AND role_id=$2")
            .bind(requester).bind(reader).execute(&mut *reply).await?;
        assert!(participant.reply_media(&mut reply, round, attempt, &uri).await?.is_none());
        reply.rollback().await?;
    }
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, requester, reader, &uri).await?,
        Some(image)
    );
    // A forged alias for the same file must not inherit the successful
    // lookup. Both repeated valid references keep their original positions.
    let references = [&uri[..], &other_uri, "not-a-reference", &uri, &audio_uri];
    assert_eq!(
        resolve_chat_files(&mut db, room, agent, requester, reader, &references).await?,
        [Some((image, true)), None, None, Some((image, true)), Some((audio, false))]
    );
    for (room_id, receiving_agent, user, role, reference) in [
        (room, agent, requester, admin, uri.as_str()),
        (room, agent + 1, requester, reader, uri.as_str()),
        (room, agent, other_manager, reader, uri.as_str()),
        (room, agent, requester, reader, other_uri.as_str()),
        (other, agent, requester, reader, other_uri.as_str()),
        (other, agent, requester, reader, uri.as_str()),
    ] {
        assert_eq!(
            resolve_chat_image(&mut db, room_id, receiving_agent, user, role, reference).await?,
            None
        );
    }

    sqlx::query("UPDATE public.agents SET user_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(other_manager)
        .execute(&mut *db)
        .await?;
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, requester, reader, &uri).await?,
        None
    );
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, other_manager, reader, &uri).await?,
        None
    );
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='FILE_EDIT'",
    )
    .bind(admin)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, requester, admin, &uri).await?,
        Some(image)
    );
    sqlx::query(
        "DELETE FROM public.role_privileges
         WHERE role_id=$1 AND privilege_id=(SELECT id FROM public.privileges WHERE code='CHAT_SEND')",
    )
    .bind(admin)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, requester, admin, &uri).await?,
        None
    );
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='CHAT_SEND'",
    )
    .bind(admin)
    .execute(&mut *db)
    .await?;
    sqlx::query("UPDATE public.assignments SET deleted_at=now() WHERE user_id=$1 AND role_id=$2")
        .bind(requester)
        .bind(admin)
        .execute(&mut *db)
        .await?;
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, requester, admin, &uri).await?,
        None
    );
    assert_eq!(
        resolve_chat_files(&mut db, room, agent, requester, admin, &references).await?,
        [None; 5]
    );
    sqlx::query("UPDATE public.assignments SET deleted_at=NULL WHERE user_id=$1 AND role_id=$2")
        .bind(requester)
        .bind(admin)
        .execute(&mut *db)
        .await?;

    assert_eq!(
        native_input::voice_channel(&mut db, room).await?,
        Some((connection, target.locator.clone()))
    );
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value)
         VALUES ($1,'chat.channel_enabled','false')",
    )
    .bind(connection)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, requester, admin, &uri).await?,
        None
    );
    assert_eq!(native_input::voice_channel(&mut db, room).await?, None);
    sqlx::query("DELETE FROM public.connection_params WHERE connection_id=$1 AND param_name='chat.channel_enabled'")
        .bind(connection).execute(&mut *db).await?;
    sqlx::query("UPDATE public.messenger_messages SET metadata=metadata || '{\"conversation_output_pending\":true}' WHERE id=$1")
        .bind(message).execute(&mut *db).await?;
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, requester, admin, &uri).await?,
        None
    );
    sqlx::query("UPDATE public.messenger_messages SET metadata=metadata-'conversation_output_pending' WHERE id=$1")
        .bind(message).execute(&mut *db).await?;
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, requester, admin, &uri).await?,
        Some(image)
    );
    sqlx::query("DELETE FROM public.file_aliases WHERE uri=$1")
        .bind(&uri)
        .execute(&mut *db)
        .await?;
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, requester, admin, &uri).await?,
        None
    );
    db.rollback().await?;
    Ok(())
}
