use super::*;

pub(super) async fn exercise(
    state: &AppState,
    client: &reqwest::Client,
    base: &str,
    token: &str,
    agent: i32,
    user: i32,
    external: Uuid,
) -> Result<(), Box<dyn std::error::Error>> {
    let pool = &state.pool;
    let room = Uuid::new_v4();
    sqlx::query("INSERT INTO services (code,label,description,connection_schema) VALUES ('chat','Chat','','{}') ON CONFLICT (code) DO NOTHING")
        .execute(pool).await?;
    sqlx::query(
        "WITH account AS (
        INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='chat' RETURNING id)
        INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
        SELECT $2,id,$2::uuid::text,'Synthetic','direct','text' FROM account",
    )
    .bind(agent)
    .bind(room)
    .execute(pool)
    .await?;
    let url = format!(
        "{}/chat/rooms/{room}/repositories",
        base.trim_end_matches("/code")
    );
    let discover = || client.get(&url).bearer_auth(token);
    let open = |uri: &str| client.post(&url).bearer_auth(token).query(&[("uri", uri)]);
    let uri = "console://second-projet/";
    let inbound = Uuid::new_v4();
    let outbound = Uuid::new_v4();
    let attached = Uuid::new_v4();
    let file = "console://projet%20d'atelier/CLAUDE.md";
    let preview = |message: Uuid, requested: &str| {
        client
            .post(format!(
                "{}/messages/{message}/previews/repository",
                url.trim_end_matches("/repositories")
            ))
            .bearer_auth(token)
            .query(&[("uri", requested)])
    };
    assert_eq!(
        preview(inbound, uri).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(discover().send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        open("file://invalid").send().await?.status(),
        StatusCode::FORBIDDEN
    );
    let identity = Uuid::new_v4();
    sqlx::query(
        "WITH identity_row AS (
        INSERT INTO messenger_users(id,service_id,external_id,galaris_user_id)
        SELECT $2,id,'user:'||$3::integer::text,$3 FROM services WHERE code='chat' RETURNING id)
        INSERT INTO messenger_room_users(room_id,user_id,role)
        SELECT $1,id,'owner' FROM identity_row",
    )
    .bind(room)
    .bind(identity)
    .bind(user)
    .execute(pool)
    .await?;
    for (id, direction, metadata) in [
        (inbound, "inbound", json!({})),
        (outbound, "outbound", json!({})),
        (attached, "inbound", json!({"resource_uris":[uri, file]})),
    ] {
        sqlx::query("INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,
                    direction,messenger_room_id,text,metadata)
                    SELECT $1,c.id,c.service_id,'internal',$1::uuid::text,$2,r.id,$3,$4
                    FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id WHERE r.id=$5")
            .bind(id).bind(direction).bind(format!("Open [repo]({uri})."))
            .bind(metadata).bind(room).execute(pool).await?;
    }
    for (message, reference) in [
        (inbound, uri),
        (Uuid::new_v4(), uri),
        (outbound, "console://second-projet"),
        (outbound, "console://somewhere-else/"),
    ] {
        assert_eq!(
            preview(message, reference).send().await?.status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        open("file://invalid").send().await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(open(uri).send().await?.status(), StatusCode::FORBIDDEN);
    let denied = discover().send().await?;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert!(denied.text().await?.contains("code_discovery_forbidden"));

    let key = state.encryption.as_deref().unwrap();
    let fixture = crate::app::console::fixture::Fixture::open(pool, key, agent).await?;
    let remote_id = Uuid::new_v4();
    sqlx::query(
        "WITH identity_row AS (
        INSERT INTO messenger_users(id,service_id,external_id,galaris_user_id)
        SELECT $1,c.service_id,'user:'||$2::integer::text,$2 FROM messenger_rooms r
        JOIN connections c ON c.id=r.connection_id WHERE r.id=$3 RETURNING id)
        INSERT INTO messenger_room_users(room_id,user_id) SELECT $3,id FROM identity_row",
    )
    .bind(remote_id)
    .bind(user)
    .bind(external)
    .execute(pool)
    .await?;
    let remote_url = format!(
        "{}/chat/rooms/{external}/repositories",
        base.trim_end_matches("/code")
    );
    let remote_list = || client.get(&remote_url).bearer_auth(token);
    let remote_open = || {
        client
            .post(&remote_url)
            .bearer_auth(token)
            .query(&[("uri", uri)])
    };
    // A personal room and CODE_ACCESS never grant discovery on another owner's Console.
    sqlx::query(
        "WITH peer AS (
           INSERT INTO users(email,hashed_password,is_active) VALUES($1,'unused',true) RETURNING id
         ) UPDATE agents SET user_id=peer.id FROM peer WHERE agents.id=$2",
    )
    .bind(format!("peer-{room}@example.invalid"))
    .bind(agent)
    .execute(pool)
    .await?;
    assert_eq!(discover().send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(open(uri).send().await?.status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE agents SET user_id=$1 WHERE id=$2")
        .bind(user)
        .bind(agent)
        .execute(pool)
        .await?;
    assert_eq!(
        discover()
            .query(&[("agent_id", agent)])
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    if let Some(dir) = std::env::var_os("GALARIS_TEST_SFTP_FIXTURE") {
        let read = |file: &str| std::fs::read_to_string(LocalPath::new(&dir).join(file));
        sqlx::query("UPDATE services SET connection_schema=jsonb_set(connection_schema::jsonb,
            '{params,private_key_passphrase}', '{\"type\":\"password\"}'::jsonb) WHERE code='console'")
            .execute(pool).await?;
        sqlx::query(
            "UPDATE connection_params SET param_value=CASE param_name
            WHEN 'username' THEN 'fixture-code' WHEN 'port' THEN $2 WHEN 'private_key' THEN $3
            WHEN 'known_host_key' THEN $4 ELSE param_value END WHERE connection_id=$1",
        )
        .bind(fixture.account)
        .bind(read("port")?.trim())
        .bind(key.encrypt(&read("client")?))
        .bind(read("server.pub")?)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO connection_params(connection_id,param_name,param_value)
            VALUES($1,'private_key_passphrase',$2)",
        )
        .bind(fixture.account)
        .bind(key.encrypt("synthetic-secret"))
        .execute(pool)
        .await?;
        let listing = discover().send().await?.error_for_status()?.bytes().await?;
        let listing: Value = serde_json::from_slice(&listing)?;
        assert_eq!(listing["truncated"], false);
        let remote = remote_list()
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        assert_eq!(serde_json::from_slice::<Value>(&remote)?, listing);
        assert!(
            listing["paths"]
                .as_array()
                .unwrap()
                .contains(&json!("second-projet"))
        );
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM code_workspaces WHERE connection_id=$1")
                .bind(fixture.account)
                .fetch_one(pool)
                .await?;
        assert_eq!(count, 0);
        // A Chat presentation can be the first registration. Its replay
        // uses the same durable display without contacting the SSH server.
        let mut tx = pool.begin().await?;
        let round = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO conversation_rounds(id,room_id,requester_user_id)
                     VALUES($1,$2,$3)",
        )
        .bind(round)
        .bind(room)
        .bind(user)
        .execute(&mut *tx)
        .await?;
        let (service, connection): (i32, i32) = sqlx::query_as(
            "SELECT c.service_id,c.id FROM messenger_rooms r
             JOIN connections c ON c.id=r.connection_id WHERE r.id=$1",
        )
        .bind(room)
        .fetch_one(&mut *tx)
        .await?;
        let scope = crate::app::code::presentation::Scope {
            room,
            agent,
            user,
            round,
            work: None,
            service,
            connection,
        };
        let args = json!({"repository":uri,"file":"","view":"files"});
        let requested = Box::pin(scope.show(&mut tx, args.clone(), None, Some(key))).await?;
        assert_eq!(requested["status"], "requested");
        assert_eq!(requested["source"], uri);
        let replay = Box::pin(scope.show(&mut tx, args.clone(), Some(&requested), None)).await?;
        assert_eq!(requested, replay);
        assert!(
            Box::pin(scope.show(
                &mut tx,
                json!({"repository":"console://other/","view":"files"}),
                Some(&requested),
                None,
            ))
            .await
            .is_err()
        );
        let rows: Vec<Uuid> = sqlx::query_scalar(
            "SELECT workspace_id FROM code_display_requests WHERE room_id=$1 AND file IS NULL",
        )
        .bind(room)
        .fetch_all(&mut *tx)
        .await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(requested["uri"], format!("galaris://code/{}", rows[0]));
        sqlx::query("DELETE FROM code_grants WHERE workspace_id=$1 AND user_id=$2")
            .bind(rows[0])
            .bind(user)
            .execute(&mut *tx)
            .await?;
        assert!(
            Box::pin(scope.show(&mut tx, args.clone(), Some(&requested), None))
                .await
                .is_err()
        );
        assert!(
            Box::pin(scope.show(&mut tx, args, None, Some(key)))
                .await
                .is_err()
        );
        tx.rollback().await?;
        let opened: Value =
            serde_json::from_slice(&open(uri).send().await?.error_for_status()?.bytes().await?)?;
        assert_eq!(opened["label"], "second-projet");
        assert_eq!(opened["mode"], "edit");
        let remote = remote_open()
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        assert_eq!(serde_json::from_slice::<Value>(&remote)?, opened);
        let linked: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM code_conversation_links WHERE room_id=$1 AND workspace_id=$2)"
        ).bind(external).bind(Uuid::parse_str(opened["id"].as_str().unwrap())?).fetch_one(pool).await?;
        assert!(linked);
        let listed = client
            .get(format!("{base}/rooms/{room}"))
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        assert_eq!(serde_json::from_slice::<Value>(&listed)?, json!([opened]));
        let view: String =
            sqlx::query_scalar("SELECT view FROM code_display_requests WHERE room_id=$1")
                .bind(room)
                .fetch_one(pool)
                .await?;
        assert_eq!(view, "files");
        assert_eq!(
            preview(attached, file).send().await?.status(),
            StatusCode::NOT_FOUND
        );
        for message in [outbound, attached] {
            let response = preview(message, uri)
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await?;
            assert_eq!(serde_json::from_slice::<Value>(&response)?, opened);
        }
        let displays: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM code_display_requests WHERE room_id=$1 AND view='files'",
        )
        .bind(room)
        .fetch_one(pool)
        .await?;
        assert_eq!(displays, 3);
        sqlx::query("UPDATE messenger_messages SET deleted_at=now() WHERE id=$1")
            .bind(outbound)
            .execute(pool)
            .await?;
        assert_eq!(
            preview(outbound, uri).send().await?.status(),
            StatusCode::NOT_FOUND
        );
        // Discovering the same checkout again must never reinstate a grant,
        // even for the Console owner.
        let registered = Uuid::parse_str(opened["id"].as_str().unwrap())?;
        sqlx::query("DELETE FROM code_grants WHERE workspace_id=$1 AND user_id=$2")
            .bind(registered)
            .bind(user)
            .execute(pool)
            .await?;
        assert_eq!(open(uri).send().await?.status(), StatusCode::FORBIDDEN);
        assert!(!sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM code_grants WHERE workspace_id=$1 AND user_id=$2)"
        ).bind(registered).bind(user).fetch_one(pool).await?);
        sqlx::query("DELETE FROM code_workspaces WHERE connection_id=$1")
            .bind(fixture.account)
            .execute(pool)
            .await?;
    } else {
        for (request, status) in [
            (discover(), StatusCode::SERVICE_UNAVAILABLE),
            (open(uri), StatusCode::SERVICE_UNAVAILABLE),
            (remote_list(), StatusCode::SERVICE_UNAVAILABLE),
            (remote_open(), StatusCode::SERVICE_UNAVAILABLE),
            (preview(outbound, uri), StatusCode::NOT_FOUND),
            (preview(attached, uri), StatusCode::NOT_FOUND),
        ] {
            let response = tokio::spawn(request.send());
            let (socket, _) =
                tokio::time::timeout(std::time::Duration::from_secs(3), fixture.server.accept())
                    .await??;
            drop(socket);
            let failure = response.await??;
            assert_eq!(failure.status(), status);
            if status == StatusCode::SERVICE_UNAVAILABLE {
                assert!(failure.text().await?.contains("code_console_unreachable"));
            }
        }
    }
    // The provider string user:<id> must never replace a revoked account link.
    sqlx::query("UPDATE messenger_users SET galaris_user_id=NULL WHERE id=$1")
        .bind(remote_id)
        .execute(pool)
        .await?;
    assert_eq!(remote_list().send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(remote_open().send().await?.status(), StatusCode::FORBIDDEN);
    fixture.close(pool).await?;
    sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1")
        .bind(room)
        .execute(pool)
        .await?;
    assert_eq!(
        open("file://invalid").send().await?.status(),
        StatusCode::FORBIDDEN
    );
    Ok(())
}
