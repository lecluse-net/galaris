use super::*;
use crate::core::{database, settings::Settings};
use serde_json::json;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_code_checkout_requires_live_grants_and_the_original_console()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let encryption =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)?;
    let pool = database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let tag = Uuid::new_v4().simple().to_string();
    let requester: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active) VALUES ($1,'synthetic',true) RETURNING id",
    ).bind(format!("checkout-{tag}@example.invalid")).fetch_one(&mut *db).await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("code-{tag}"))
        .fetch_one(&mut *db)
        .await?;
    let other_role: i32 =
        sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
            .bind(format!("other-{tag}"))
            .fetch_one(&mut *db)
            .await?;
    sqlx::query("INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1,$2,true),($1,$3,false)")
        .bind(requester).bind(role).bind(other_role).execute(&mut *db).await?;
    sqlx::query("INSERT INTO public.role_privileges (role_id, privilege_id) SELECT $1,id FROM public.privileges WHERE code='CODE_ACCESS'")
        .bind(role).execute(&mut *db).await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label, gender) VALUES ($1, 'F') RETURNING id",
    )
    .bind(format!("Synthetic {tag}"))
    .fetch_one(&mut *db)
    .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name) VALUES ($1,$2,$3,'Synthetic','Code') RETURNING id",
    ).bind(format!("code-{tag}")).bind(requester).bind(title).fetch_one(&mut *db).await?;

    // Keep an explicit password schema so the effective connection uses the
    // same Fernet values and defaults as a migrated Console account.
    let schema = json!({"params": {
        "host": {"type":"string"}, "port": {"type":"integer"}, "username": {"type":"string"},
        "private_key": {"type":"password"}, "private_key_passphrase": {"type":"password"},
        "known_host_key": {"type":"string"}, "connect_timeout_s": {"type":"number"},
        "code_runtime_port": {"type":"integer"}, "code_runtime_token": {"type":"password"}
    }});
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services (code,label,description,connection_schema,created_at,updated_at)
         VALUES ('console','Console','Synthetic',$1,now(),now())
         ON CONFLICT (code) DO UPDATE SET connection_schema=EXCLUDED.connection_schema,global_params=NULL RETURNING id",
    ).bind(&schema).fetch_one(&mut *db).await?;
    let console: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id",
    ).bind(service).bind(agent).fetch_one(&mut *db).await?;
    let expected = [
        ("host", "console.example.invalid".into()),
        ("port", "2222".into()),
        ("username", "équipe".into()),
        ("private_key", encryption.encrypt("synthetic private key")),
        ("private_key_passphrase", encryption.encrypt("hélice 🚀")),
        ("known_host_key", "synthetic host key".into()),
        ("connect_timeout_s", "11.5".into()),
        ("code_runtime_port", "4321".into()),
        (
            "code_runtime_token",
            encryption.encrypt("opaque: \"ref\", with \\"),
        ),
    ];
    for (name, value) in expected {
        sqlx::query("INSERT INTO public.connection_params (connection_id,param_name,param_value) VALUES ($1,$2,$3)")
            .bind(console).bind(name).bind(value).execute(&mut *db).await?;
    }
    let fingerprint: String = sqlx::query_scalar(
        // Build the pre-existing Python serialization independently of the Rust resolver.
        "SELECT encode(sha256(convert_to(replace($1, 'CONNECTION_NUMBER', $2::integer::text), 'utf8')), 'hex')",
    ).bind(r#"{"config": {"code_runtime_port": 4321, "code_runtime_token": "**********", "command_timeout_s": 300.0, "connect_timeout_s": 11.5, "connection_id": CONNECTION_NUMBER, "host": "console.example.invalid", "known_host_key": "synthetic host key", "port": 2222, "private_key": "**********", "private_key_passphrase": "**********", "username": "\u00e9quipe"}, "key": "synthetic private key", "passphrase": "h\u00e9lice \ud83d\ude80", "runtime": "opaque: \"ref\", with \\"}"#)
        .bind(console).fetch_one(&mut *db).await?;

    sqlx::query("INSERT INTO public.services (code,label,description,connection_schema,created_at,updated_at) VALUES ('chat','Chat','Synthetic','{}',now(),now()) ON CONFLICT (code) DO NOTHING")
        .execute(&mut *db).await?;
    let chat: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active) SELECT id,$1,true FROM public.services WHERE code='chat' RETURNING id",
    ).bind(agent).fetch_one(&mut *db).await?;
    let room = Uuid::new_v4();
    sqlx::query("INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type) VALUES ($1,$2,$3,'Synthetic','direct','text')")
        .bind(room).bind(chat).bind(tag).execute(&mut *db).await?;
    let workspace = Uuid::new_v4();
    sqlx::query("INSERT INTO public.code_workspaces (id,connection_id,agent_id,owner_user_id,label,root,home,git_paths,generation,connection_fingerprint)
        VALUES ($1,$2,$3,$4,'Synthetic','/home/équipe/projet','/home/équipe','[\"/home/équipe/projet/.git\"]',$5,$6)")
        .bind(workspace).bind(console).bind(agent).bind(requester).bind("2".repeat(64)).bind(fingerprint).execute(&mut *db).await?;
    sqlx::query(
        "INSERT INTO public.code_conversation_links (id,workspace_id,room_id) VALUES ($1,$2,$3)",
    )
    .bind(Uuid::new_v4())
    .bind(workspace)
    .bind(room)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.code_grants (id,workspace_id,user_id,mode) VALUES ($1,$2,$3,'edit')",
    )
    .bind(Uuid::new_v4())
    .bind(workspace)
    .bind(requester)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.code_grants (id,workspace_id,agent_id,mode) VALUES ($1,$2,$3,'edit')",
    )
    .bind(Uuid::new_v4())
    .bind(workspace)
    .bind(agent)
    .execute(&mut *db)
    .await?;

    let scope = CheckoutScope {
        workspace,
        room,
        agent,
        requester,
        role: Some(role),
    };
    let fence = admit(&mut db, scope, &encryption).await.unwrap();
    assert_eq!(fence.connection, console);
    assert_eq!(fence.generation, "2".repeat(64));
    assert!(authorize_fork(&mut db, scope, &fence, &encryption).await.is_ok());
    assert!(
        matches!(prepare(&mut db, scope, &encryption).await, Ok(resolved) if resolved.connection == console)
    );
    assert!(matches!(
        prepare(
            &mut db,
            CheckoutScope {
                role: Some(other_role),
                ..scope
            },
            &encryption
        )
        .await,
        Err(CheckoutError::Forbidden)
    ));
    assert!(matches!(
        prepare(
            &mut db,
            CheckoutScope {
                room: Uuid::new_v4(),
                ..scope
            },
            &encryption
        )
        .await,
        Err(CheckoutError::Forbidden)
    ));

    for subject in ["user_id", "agent_id"] {
        let changed = format!(
            "UPDATE public.code_grants SET mode=$2 WHERE workspace_id=$1 AND {subject} IS NOT NULL"
        );
        sqlx::query(&changed)
            .bind(workspace)
            .bind("read")
            .execute(&mut *db)
            .await?;
        assert!(matches!(
            prepare(&mut db, scope, &encryption).await,
            Err(CheckoutError::Forbidden)
        ));
        assert!(matches!(
            authorize_fork(&mut db, scope, &fence, &encryption).await,
            Err(CheckoutError::Forbidden)
        ));
        sqlx::query(&changed)
            .bind(workspace)
            .bind("edit")
            .execute(&mut *db)
            .await?;
    }
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(console)
        .execute(&mut *db)
        .await?;
    assert!(matches!(
        prepare(&mut db, scope, &encryption).await,
        Err(CheckoutError::Forbidden)
    ));
    sqlx::query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(console)
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE public.connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='private_key'")
        .bind(console).bind(encryption.encrypt("rotated synthetic key")).execute(&mut *db).await?;
    assert!(matches!(
        prepare(&mut db, scope, &encryption).await,
        Err(CheckoutError::Changed)
    ));
    assert!(matches!(
        authorize_fork(&mut db, scope, &fence, &encryption).await,
        Err(CheckoutError::Changed)
    ));
    db.rollback().await?;
    Ok(())
}
