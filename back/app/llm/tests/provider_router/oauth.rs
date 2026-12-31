use super::*;
use jsonwebtoken::{EncodingKey, Header, encode};

#[path = "oauth/device.rs"]
pub(super) mod device;

async fn session(pool: &PgPool, user: i32) -> String {
    let encryption =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let signing = crate::core::params::auth_key(pool, &encryption)
        .await
        .unwrap();
    let (email,version,role):(String,i32,i32)=sqlx::query_as(
        "SELECT email,auth_version,role_id FROM users u JOIN assignments a ON a.user_id=u.id WHERE u.id=$1")
        .bind(user).fetch_one(pool).await.unwrap();
    encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"role_id":role,
        "auth_version":version,"exp":chrono::Utc::now().timestamp()+300}),
        &EncodingKey::from_secret(signing.as_bytes()).expect("valid test signing key"),
    )
    .unwrap()
}

pub(super) async fn browser(
    pool: &PgPool,
    client: &reqwest::Client,
    providers: &str,
    editor: i32,
    owner: i32,
    gate: &device::Gate,
) {
    let privileged = session(pool, editor).await;
    let personal = session(pool, owner).await;
    crate::provider_fixtures::deny_queued_writer(
        pool,
        editor,
        "LLM_PROVIDER_EDIT",
        "SELECT pg_advisory_xact_lock(5497933, 2)",
        client
            .put(format!("{providers}/catalog/openai-chatgpt"))
            .bearer_auth(&privileged)
            .json(&json!({"subscription_acknowledged":true,"max_concurrent_calls":12})),
    )
    .await;
    let id:i32=sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,catalog_code,provider_type,base_url,api_key,user_id,subscription_acknowledged,oauth_credentials,oauth_device_challenge,is_active)
         VALUES($1,'openai-chatgpt','openai_chatgpt',$2,'synthetic-unused-key',$3,true,'synthetic-secret',$4,true) RETURNING id")
         .bind(format!("Synthetic OAuth authority {}",Uuid::new_v4())).bind(crate::bridge::openai::CHATGPT_PROFILE.base_url)
         .bind(owner).bind(json!({"digest":"already-replaced","expires":chrono::Utc::now().timestamp()+300,
              "actor":editor,"delegation":{"actor":editor,"owner":owner}}))
         .fetch_one(pool).await.unwrap();
    let url = format!("{providers}/{id}/oauth");
    let poll =
        |who: &str, on_behalf_of: Option<i32>| {
            client.post(format!("{url}/device/poll")).bearer_auth(who)
        .json(&json!({"device_auth_id":"earlier","user_code":"old","on_behalf_of":on_behalf_of}))
        };
    json_response(poll(&privileged, None), StatusCode::FORBIDDEN).await;
    json_response(poll(&privileged, Some(owner)), StatusCode::CONFLICT).await;
    json_response(poll(&personal, None), StatusCode::CONFLICT).await;
    let refused = json_response(
        client.delete(&url).bearer_auth(&privileged),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(refused["detail"]["code"], "subscription_user_mismatch");
    assert_eq!(refused["detail"]["relogin_required"], false);
    let state = || {
        sqlx::query_scalar::<_,bool>("SELECT oauth_credentials IS NOT NULL AND oauth_device_challenge IS NOT NULL FROM llm_providers WHERE id=$1").bind(id).fetch_one(pool)
    };
    assert!(state().await.unwrap());
    json_response(
        client.delete(&url).bearer_auth(&personal),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert!(sqlx::query_scalar::<_,bool>("SELECT oauth_credentials IS NULL AND oauth_device_challenge IS NULL FROM llm_providers WHERE id=$1").bind(id).fetch_one(pool).await.unwrap());
    device::exchange(
        pool,
        client,
        &url,
        id,
        &privileged,
        &personal,
        editor,
        owner,
        gate,
    )
    .await;
    let update = |id: i32, body: Value| {
        client
            .put(format!("{providers}/{id}"))
            .bearer_auth(&privileged)
            .json(&body)
    };
    json_response(
        update(id, json!({"subscription_acknowledged":true})),
        StatusCode::FORBIDDEN,
    )
    .await;
    let model:i32=sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label) VALUES($1,$2,'test','test') RETURNING id")
        .bind(id).bind(format!("personal-{}",Uuid::new_v4())).fetch_one(pool).await.unwrap();
    sqlx::query("UPDATE llm_providers SET oauth_credentials='synthetic-rebound', subscription_acknowledged=true, is_active=true, oauth_device_challenge='{}' WHERE id=$1")
        .bind(id).execute(pool).await.unwrap();
    let renamed = json_response(
        update(id, json!({"connection_label":"Personal"})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(renamed["oauth_connected"], true);
    let reassigned = json_response(update(id, json!({"user_id":editor})), StatusCode::OK).await;
    let new_id = reassigned["id"].as_i64().unwrap() as i32;
    assert_eq!(reassigned["configuration"]["connection_label"], "Personal");
    assert_ne!(id, new_id);
    assert_eq!(reassigned["user_id"], editor);
    assert_eq!(reassigned["oauth_connected"], true);
    assert!(!reassigned.to_string().contains("synthetic-rebound"));
    let retired = |provider: i32| {
        sqlx::query_scalar::<_,bool>("SELECT user_id IS NULL AND NOT is_active AND NOT chatgpt_configured AND NOT subscription_acknowledged AND oauth_credentials IS NULL AND oauth_device_challenge IS NULL AND deleted_at IS NULL FROM llm_providers WHERE id=$1")
        .bind(provider).fetch_one(pool)
    };
    assert!(retired(id).await.unwrap());
    let connection = |user: Option<i32>| {
        client.post(providers).bearer_auth(&privileged)
        .json(&json!({"catalog_code":"openai-chatgpt","name":"staged","connection_label":"  Backup  ","base_url":"https://example.invalid","user_id":user,"subscription_acknowledged":true}))
    };
    let staged = json_response(connection(None), StatusCode::CREATED).await;
    assert_eq!(staged["catalog_code"], "openai-chatgpt");
    assert_eq!(staged["provider_type"], "openai_chatgpt");
    let staged_id = staged["id"].as_i64().unwrap() as i32;
    assert!(staged["user_id"].is_null());
    assert_eq!(staged["subscription_acknowledged"], true);
    assert_eq!(staged["is_active"], false);
    let (model_id, model_token) = token(pool, "model-reader", false).await;
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p
        WHERE a.user_id=$1 AND p.code='LLM_MODEL_ACCESS'",
    )
    .bind(model_id)
    .execute(pool)
    .await
    .unwrap();
    let catalog = |token: &str| {
        client
            .get(format!("{providers}/catalog"))
            .bearer_auth(token)
    };
    let card = |response: &Value| {
        response["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["code"] == "openai-chatgpt")
            .unwrap()
            .clone()
    };
    let public = json_response(catalog(&model_token), StatusCode::OK).await;
    assert_eq!(public["users"].as_array().unwrap().len(), 1);
    assert_eq!(public["users"][0]["id"], model_id);
    assert!(public["active_user_count"].as_i64().unwrap() >= 3);
    assert_eq!(card(&public)["chatgpt_connections"], json!([]));
    let manager = json_response(catalog(&privileged), StatusCode::OK).await;
    let own = card(&manager);
    assert_eq!(own["chatgpt_connections"][0]["provider_id"], new_id);
    assert!(own["chatgpt_max_concurrent_calls"].is_number());
    assert!(
        own["chatgpt_connections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["provider_id"] == staged_id
                && row["can_stage_oauth"] == true
                && row["connection_label"] == "Backup"
                && row["staging_acknowledged"] == true)
    );
    assert!(!manager.to_string().contains("synthetic-rebound"));
    sqlx::query("UPDATE llm_providers SET is_active=true, oauth_credentials=$2 WHERE id=$1")
        .bind(staged_id)
        .bind(json!({"access_token":"synthetic-staged"}).to_string())
        .execute(pool)
        .await
        .unwrap();
    let quota = || {
        client
            .get(format!("{providers}/{staged_id}/quota"))
            .bearer_auth(&privileged)
    };
    let usage = json_response(quota(), StatusCode::OK).await;
    assert_eq!(usage["windows"][0]["used_percent"].as_f64(), Some(18.0));
    sqlx::query("UPDATE llm_providers SET oauth_credentials=NULL WHERE id=$1")
        .bind(staged_id)
        .execute(pool)
        .await
        .unwrap();
    let assigned = json_response(
        update(staged_id, json!({"user_id":owner,"connection_label":""})),
        StatusCode::OK,
    )
    .await;
    assert!(assigned["configuration"]["connection_label"].is_null());
    assert_eq!(assigned["id"], staged_id);
    assert_eq!(assigned["subscription_acknowledged"], false);
    sqlx::query("UPDATE llms SET llm_provider_id=$1 WHERE id=$2")
        .bind(staged_id)
        .bind(model)
        .execute(pool)
        .await
        .unwrap();
    for remove in [staged_id, new_id] {
        json_response(
            client
                .delete(format!("{providers}/{remove}"))
                .bearer_auth(&privileged),
            StatusCode::NO_CONTENT,
        )
        .await;
        assert!(retired(remove).await.unwrap());
    }
    let consent = format!(
        "{}/llm/me/chatgpt",
        providers.strip_suffix("/llm-providers").unwrap()
    );
    for acknowledged in [true, false] {
        json_response(
            client
                .put(&consent)
                .bearer_auth(&personal)
                .json(&json!({"subscription_acknowledged":acknowledged})),
            StatusCode::OK,
        )
        .await;
        let mine = json_response(client.get(&consent).bearer_auth(&personal), StatusCode::OK).await;
        assert_eq!(mine.is_null(), !acknowledged);
    }
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT deleted_at IS NULL FROM llms WHERE id=$1")
            .bind(model)
            .fetch_one(pool)
            .await
            .unwrap()
    );
}
