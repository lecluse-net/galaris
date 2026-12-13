use super::*;
use crate::{app::messenger::native_room, core::settings::Settings};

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
    let other = direct
        .create(&mut db, requester, None, None, true)
        .await?
        .unwrap();
    let target = native_input::lock_target(&mut db, room, requester)
        .await?
        .unwrap();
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
            resource_uris: &[],
            displayed_repository: None,
            project_task_id: None,
            context_hash: None,
            context_service: None,
        },
        None,
    )
    .await?
    .unwrap();
    let image = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.messenger_files (id,connection_id,name,mime_type,kind)
         VALUES ($1,$2,'synthetic.png','image/png','image')",
    )
    .bind(image)
    .bind(connection)
    .execute(&mut *db)
    .await?;
    sqlx::query("INSERT INTO public.messenger_message_files VALUES ($1,0,$2)")
        .bind(message)
        .bind(image)
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO public.files (id,name,media_type,size_bytes,sha256,backend,storage_key)
         VALUES ($1,'synthetic.png','image/png',80,repeat('0',64),'disk',$2)",
    )
    .bind(image)
    .bind(format!("unopened-{image}"))
    .execute(&mut *db)
    .await?;
    let uri = format!("chat://chat:direct:{agent}:{requester}:{room}/{image}");
    let other_uri = format!("chat://chat:direct:{agent}:{requester}:{other}/{image}");
    sqlx::query(
        "INSERT INTO public.file_aliases (id,uri,file_id)
         VALUES (gen_random_uuid(),$1,$3),(gen_random_uuid(),$2,$3)",
    )
    .bind(&uri)
    .bind(&other_uri)
    .bind(image)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        resolve_chat_image(&mut db, room, agent, requester, reader, &uri).await?,
        Some(image)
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
    sqlx::query("UPDATE public.assignments SET deleted_at=NULL WHERE user_id=$1 AND role_id=$2")
        .bind(requester)
        .bind(admin)
        .execute(&mut *db)
        .await?;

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
