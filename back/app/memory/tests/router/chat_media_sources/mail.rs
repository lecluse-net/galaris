use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

pub(super) async fn exercise(
    pool: &sqlx::PgPool,
    agent: i32,
    node: Uuid,
    role: i32,
    encryption: &Encryption,
    client: &reqwest::Client,
    endpoint: &str,
    token: &str,
) -> TestResult<()> {
    let key = Encryption::from_master_key(Some("synthetic-key-for-mail-fingerprint-1234"), false).unwrap();
    let (port, server) = crate::bridge::mail::indexed::serve_indexed().await;
    let code = format!("inbox-{}", Uuid::new_v4().simple());
    let mut tx = pool.begin().await?;
    let protocol = json!({"settings":{"imap_host":"127.0.0.1","imap_port":port.to_string(),
        "smtp_host":"smtp.example.test"},"param_map":{"email_address":"email","imap_username":"email",
        "smtp_username":"email","imap_password":"password","smtp_password":"password"}});
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,mail_config)
         VALUES($1,'Synthetic archive account','',$2,$3) RETURNING id",
    )
    .bind(&code)
    .bind(json!({"params":{"email":{"type":"string"},"password":{"type":"password"}}}))
    .bind(protocol)
    .fetch_one(&mut *tx)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
        VALUES($1,$2,true) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES ($1,'email','fixture@example.test'),($1,'password',$2)",
    )
    .bind(connection)
    .bind(encryption.encrypt("synthetic secret"))
    .execute(&mut *tx)
    .await?;
    let reference = format!(
        "m1_{}",
        URL_SAFE_NO_PAD.encode(br#"{"mailbox":"INBOX","uid_validity":701,"uid":23}"#)
    );
    let uri = format!("{code}://account/{connection}/indexed/{reference}/2/body.txt");
    bind_catalogue(&mut tx, node, connection, &uri).await?;
    let attachment = uri.replace("body.txt", "part-2");
    bind_catalogue(&mut tx, node, connection, &attachment).await?;
    let digest = crate::app::memory::projection::digest("synthetic");
    let analysis = media_item(&mut tx, agent, "Mail analysis", json!({(&uri):digest})).await?;
    sqlx::query("UPDATE public.memory_items SET keywords=$2 WHERE id=$1")
        .bind(analysis)
        .bind(json!(["mail-analysis"]))
        .execute(&mut *tx)
        .await?;
    let tool = crate::app::services::management_read::mail_consent_tool(&mut tx, service)
        .await?
        .unwrap();
    let mut consent = json!({"tool":tool,"params":{"email":"fixture@example.test","password":"synthetic secret"},
        "classification":"ask","reason":"Email processing requires consent unless its sender is already a contact"});
    consent.sort_all_objects();
    // Frozen with Python's _to_internal, tool_authorization_configuration
    // and fingerprint on this synthetic service before allocating a TLS port.
    let mut python = consent.clone();
    python["tool"]["code"] = json!("mail-hmac-fixture");
    python["tool"]["mail"]["settings"]["imap_port"] = json!("993");
    assert_eq!(
        hex::encode(key.authenticate(b"galaris-action-v1:", &serde_json::to_vec(&python)?)),
        "d46c30dd3188c318b67ecb916fcfa11d1a397bb4c436a988edfe77d55c2d72be",
        "{python}"
    );
    let signed = hex::encode(encryption.authenticate(b"galaris-action-v1:", &serde_json::to_vec(&consent)?));
    sqlx::query("INSERT INTO public.mail_inbound_receipts(
        id,agent_id,connection_id,agent_label,message_ref,sender_address,subject,summary,content,known_contact,
        dispatch_requested,status,authorization_generation,configuration_fingerprint,waiting_contexts,
        authorized_at,created_at,updated_at)
        VALUES(gen_random_uuid(),$1,$2,'Synthetic agent',$3,'author@example.test','Synthetic','{}',$4,false,
          false,'authorized',2,$5,'[]',now(),now(),now())")
        .bind(agent).bind(connection).bind(&reference).bind(json!({"ref":reference,"body":"synthetic",
           "body_format":"plain","body_start":0,"body_end":9,"body_total":9,
           "attachments":[{"part_id":"part-2","filename":"fixture.wav","size":12,"uri":attachment}]}))
        .bind(&signed).execute(&mut *tx).await?;
    tx.commit().await?;
    let read = || async {
        client
            .post(endpoint)
            .bearer_auth(token)
            .json(&json!({"agent_id":agent,"keyword":CATALOGUE}))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    assert_eq!(read().await?["hits"], json!([]));
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='MAIL_ACCESS'",
    )
    .bind(role)
    .execute(pool)
    .await?;
    let admitted = read().await?;
    let locations = admitted["hits"][0]["item"]["urls"].as_array().unwrap();
    assert_eq!(locations.len(), 2, "{admitted}");
    assert!(locations.contains(&json!(uri)) && locations.contains(&json!(attachment)));
    let analyses = || async {
        client
            .post(endpoint)
            .bearer_auth(token)
            .json(&json!({"agent_id":agent,"keyword":"mail-analysis"}))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    assert_eq!(analyses().await?["hits"][0]["item"]["id"], json!(analysis));
    sqlx::query("UPDATE public.mail_inbound_receipts SET content=jsonb_set(content,'{body}',to_jsonb('different'::text)) WHERE connection_id=$1")
        .bind(connection).execute(pool).await?;
    assert_eq!(analyses().await?["hits"], json!([]));
    server.await?;
    sqlx::query("UPDATE public.mail_inbound_receipts SET authorization_generation=3 WHERE connection_id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    assert_eq!(read().await?["hits"], json!([]));
    Ok(())
}
