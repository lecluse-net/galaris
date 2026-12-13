use std::time::Duration;

use super::*;
use crate::app::{
    harness::contracts::InferenceError,
    llm::{
        model_admission::prepare_direct_model, setup_status::has_configured_chat_model_for_provider,
    },
    onboarding, plugin,
    plugin::provider_tests::{fixture_archive_with_aliases, upload},
};

/// Hold the assignment or registry fence until the authenticated writer queues, then
/// revoke its exact privilege before the mutation can acquire the fence.
pub(super) async fn deny_queued_writer(
    pool: &PgPool,
    user: i32,
    privilege: &str,
    fence: &str,
    request: reqwest::RequestBuilder,
) {
    let mut tx = pool.begin().await.unwrap();
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query(fence).execute(&mut *tx).await.unwrap();
    let update = tokio::spawn(async move { json_response(request, StatusCode::FORBIDDEN).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let queued: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE locktype='advisory' AND NOT granted
                   AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(blocker)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            if queued {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the authenticated HTTP write must reach the held fence");
    let (role, grant): (i32, i32) = sqlx::query_as(
        "DELETE FROM public.role_privileges rp USING public.assignments a, public.privileges p
         WHERE rp.role_id=a.role_id AND rp.privilege_id=p.id AND a.user_id=$1 AND p.code=$2
         RETURNING rp.role_id,rp.privilege_id",
    )
    .bind(user)
    .bind(privilege)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    update.await.unwrap();
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id) VALUES ($1,$2)")
        .bind(role)
        .bind(grant)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable rust_test and the synthetic signed publisher policy"]
async fn postgres_signed_chat_provider_follows_live_selection_without_falling_back() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (editor_id, editor) = token(&pool, "signed-provider-editor", false).await;
    let (_, unprivileged) = token(&pool, "signed-provider-denied", false).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT a.role_id,p.id FROM public.assignments a CROSS JOIN public.privileges p
         WHERE a.user_id=$1 AND p.code=ANY($2)",
    )
    .bind(editor_id)
    .bind(["PLUGIN_EDIT", "LLM_PROVIDER_EDIT", "LLM_MODEL_EDIT"])
    .execute(&pool)
    .await
    .unwrap();
    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api", listener.local_addr().unwrap());
    let router = routes()
        .merge(plugin::routes())
        .merge(onboarding::routes())
        .with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let code = format!("synthetic.provider-{}", Uuid::new_v4().simple());
    let providers = format!("{api}/llm-providers");
    let catalog = format!("{providers}/catalog");
    let config = format!("{catalog}/{code}");
    let plugins = format!("{api}/plugins");
    let readiness = || async {
        let body = json_response(
            client
                .get(format!("{api}/onboarding/overview"))
                .bearer_auth(&editor),
            StatusCode::OK,
        )
        .await;
        assert_eq!(body["llm_provider"]["has_privilege"], true);
        let configured = body["llm_provider"]["has_data"].as_bool().unwrap();
        assert_eq!(body["llm_provider"]["show"], !configured);
        configured
    };
    let provider_ready = async |id: i64| {
        has_configured_chat_model_for_provider(&mut *pool.acquire().await.unwrap(), id as i32)
            .await
            .unwrap()
    };
    let card = || async {
        let catalogue =
            json_response(client.get(&catalog).bearer_auth(&editor), StatusCode::OK).await;
        assert!(
            catalogue["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["code"] == "openai-api")
        );
        catalogue["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["code"] == code)
            .cloned()
    };
    let change = async |plugin_code: &str, version: &str, action: &str, host: &str| {
        json_response(
            client
                .post(format!("{plugins}/{plugin_code}/{version}/{action}"))
                .bearer_auth(&editor)
                .json(&json!({"host_identity":host})),
            StatusCode::OK,
        )
        .await;
    };
    let activate =
        async |plugin_code: &str, version: &str, endpoint: &str, auth: &str, aliases: &[&str]| {
            let archive =
                fixture_archive_with_aliases(plugin_code, version, endpoint, auth, aliases);
            let preview = json_response(
                client
                    .post(format!("{plugins}/preview"))
                    .bearer_auth(&editor)
                    .multipart(upload(&archive)),
                StatusCode::OK,
            )
            .await;
            let host = preview["host_identity"].as_str().unwrap();
            assert_eq!(
                preview["compatibility"], "supported",
                "use a packaged host version compatible with the fixture, e.g. 0.2.0"
            );
            let form = upload(&archive)
                .text("host_identity", host.to_owned())
                .text("digest", preview["digest"].as_str().unwrap().to_owned());
            json_response(
                client
                    .post(format!("{plugins}/install"))
                    .bearer_auth(&editor)
                    .multipart(form),
                StatusCode::OK,
            )
            .await;
            change(plugin_code, version, "activate", host).await;
            host.to_owned()
        };
    let configure = async |token: &str, body: Value, status: StatusCode| {
        json_response(client.put(&config).bearer_auth(token).json(&body), status).await
    };
    let model = async |provider_id: i64, model: &str, capability: &str, status: StatusCode| {
        json_response(
            client
                .post(format!("{providers}/llms"))
                .bearer_auth(&editor)
                .json(&json!({
                    "llm_provider_id":provider_id, "code":model, "llm_name":model,
                    "label":model, "primary_capability":capability,
                })),
            status,
        )
        .await
    };

    const ORIGINAL: &str = "https://synthetic-provider.example.invalid/v1";
    const ALIAS: &str = "https://synthetic-provider-alias.example.invalid/v1";
    const MOVED: &str = "https://synthetic-replacement.example.invalid/v1";
    assert!(card().await.is_none());
    let original_readiness = readiness().await;
    activate(&code, "1.0.0", ORIGINAL, "api_key", &[ALIAS]).await;
    let signed = card().await.unwrap();
    assert_eq!(signed["auth_type"], "api_key");
    assert_eq!(signed["capabilities"], json!(["chat"]));
    assert_eq!(signed["connection"], Value::Null);
    configure(
        &unprivileged,
        json!({"api_key":"synthetic-denied"}),
        StatusCode::FORBIDDEN,
    )
    .await;
    let connection = configure(&editor, json!({}), StatusCode::OK).await;
    assert_eq!(connection["catalog_code"], code);
    assert_eq!(connection["base_url"], ORIGINAL);
    let provider_id = connection["id"].as_i64().unwrap();
    model(
        provider_id,
        "signed-not-embedding",
        "embedding",
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let chat = model(
        provider_id,
        "signed-chat-fixture",
        "chat",
        StatusCode::CREATED,
    )
    .await;
    let llm_id = chat["id"].as_i64().unwrap() as i32;
    let admit =
        async |id| prepare_direct_model(&pool, Some(&encryption), id, editor_id, false).await;
    assert!(!provider_ready(provider_id).await);
    assert_eq!(readiness().await, original_readiness);
    assert!(matches!(
        admit(llm_id).await,
        Err(InferenceError::Unavailable(_))
    ));

    // Historical connections may retain only the endpoint, not the catalogue
    // code. Readiness must still apply the active signed declaration's auth rule.
    const LEGACY_ENDPOINT: &str = "https://synthetic-provider.example.invalid/v1/";
    const LEGACY_ALIAS: &str = "https://SYNTHETIC-PROVIDER-ALIAS.example.invalid/v1/";
    const SET_TEST_CONNECTION: &str =
        "UPDATE public.llm_providers SET catalog_code=$2, base_url=$3, api_key=$4 WHERE id=$1";
    let update_legacy_connection =
        async |catalog_code: Option<&str>, base_url: &str, api_key: Option<&str>| {
            sqlx::query(SET_TEST_CONNECTION)
                .bind(provider_id)
                .bind(catalog_code)
                .bind(base_url)
                .bind(api_key)
                .execute(&pool)
                .await
                .unwrap();
        };
    let legacy_key = encryption.encrypt("synthetic-legacy-key");
    for endpoint in [LEGACY_ENDPOINT, LEGACY_ALIAS] {
        update_legacy_connection(None, endpoint, None).await;
        assert_eq!(
            readiness().await,
            original_readiness,
            "{endpoint} needs a key"
        );
        assert!(!provider_ready(provider_id).await);
        update_legacy_connection(None, endpoint, Some(&legacy_key)).await;
        assert!(provider_ready(provider_id).await);
        assert!(readiness().await);
    }

    // Two active signatures claiming the same endpoint cannot make an uncoded
    // connection ready, even if a key exists and one profile would accept it.
    let competing_code = format!("{code}-conflicting-alias");
    let competing_host = activate(
        &competing_code,
        "1.0.0",
        "https://synthetic-competing-provider.example.invalid/v1",
        "optional_api_key",
        &[ALIAS],
    )
    .await;
    assert_eq!(
        readiness().await,
        original_readiness,
        "ambiguous signed URL"
    );
    assert!(!provider_ready(provider_id).await);
    change(&competing_code, "1.0.0", "deactivate", &competing_host).await;
    assert!(provider_ready(provider_id).await);
    assert!(readiness().await);
    change(&competing_code, "1.0.0", "remove", &competing_host).await;
    update_legacy_connection(Some(&code), ORIGINAL, None).await;

    let connection = configure(
        &editor,
        json!({"api_key":"synthetic-signed-api-key"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(connection["api_key_configured"], true);
    assert!(!connection.to_string().contains("synthetic-signed-api-key"));
    let key = || async {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT api_key FROM public.llm_providers WHERE id=$1",
        )
        .bind(provider_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let encrypted = key().await.unwrap();
    assert_eq!(
        encryption.decrypt(&encrypted).unwrap(),
        "synthetic-signed-api-key"
    );
    configure(
        &editor,
        json!({"max_concurrent_calls":2, "api_key":"**********"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(key().await.as_deref(), Some(encrypted.as_str()));
    let stored_metadata = json!({"fixture": {
        "label":"Visible", "access_token":"synthetic-historical-credential",
        "url":"https://manual.example.invalid/v1?region=fixture&token=synthetic-secret-query",
    }});
    let visible_metadata = json!({"fixture": {
        "label":"Visible", "url":"https://manual.example.invalid/v1?region=fixture",
    }});
    sqlx::query("UPDATE public.llm_providers SET configuration=$2 WHERE id=$1")
        .bind(provider_id)
        .bind(&stored_metadata)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        card().await.unwrap()["connection"]["configuration"],
        visible_metadata
    );
    let echoed = configure(
        &editor,
        json!({"configuration":visible_metadata}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(echoed["configuration"], visible_metadata);
    let metadata_from_store: Value =
        sqlx::query_scalar("SELECT configuration FROM public.llm_providers WHERE id=$1")
            .bind(provider_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(metadata_from_store, stored_metadata);

    deny_queued_writer(
        &pool,
        editor_id,
        "LLM_PROVIDER_EDIT",
        "SELECT pg_advisory_xact_lock(hashtextextended('plugin-releases',0))",
        client
            .put(&config)
            .bearer_auth(&editor)
            .json(&json!({"api_key":null})),
    )
    .await;
    assert_eq!(key().await.as_deref(), Some(encrypted.as_str()));
    deny_queued_writer(
        &pool,
        editor_id,
        "LLM_MODEL_EDIT",
        "SELECT pg_advisory_xact_lock(hashtextextended('plugin-releases',0))",
        client
            .put(format!("{providers}/llms/{llm_id}"))
            .bearer_auth(&editor)
            .json(&json!({"label":"Not allowed"})),
    )
    .await;
    let saved_label: String = sqlx::query_scalar("SELECT label FROM public.llms WHERE id=$1")
        .bind(llm_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved_label, "signed-chat-fixture");

    assert!(provider_ready(provider_id).await);
    assert!(readiness().await);
    let admitted = admit(llm_id).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    admitted.lock_signed_registry(&mut tx).await.unwrap();
    admitted.recheck_signed(&mut tx).await.unwrap();
    tx.commit().await.unwrap();

    let host = activate(&code, "1.1.0", MOVED, "optional_api_key", &[]).await;
    let signed = card().await.unwrap();
    assert_eq!(signed["auth_type"], "optional_api_key");
    assert_eq!(signed["default_base_url"], MOVED);
    assert!(!provider_ready(provider_id).await);
    assert_eq!(readiness().await, original_readiness);
    assert!(matches!(
        admit(llm_id).await,
        Err(InferenceError::Unavailable(_))
    ));
    let mut tx = pool.begin().await.unwrap();
    admitted.lock_signed_registry(&mut tx).await.unwrap();
    assert!(matches!(
        admitted.recheck_signed(&mut tx).await,
        Err(InferenceError::Unavailable(_))
    ));
    tx.rollback().await.unwrap();
    configure(&editor, json!({}), StatusCode::CONFLICT).await;
    assert_eq!(key().await.as_deref(), Some(encrypted.as_str()));
    let connection = configure(&editor, json!({"api_key":null}), StatusCode::OK).await;
    assert_eq!(connection["id"], provider_id);
    assert_eq!(connection["base_url"], MOVED);
    assert!(key().await.is_none());
    assert!(provider_ready(provider_id).await);
    assert!(readiness().await);
    let admitted = admit(llm_id).await.unwrap();

    change(&code, "1.1.0", "deactivate", &host).await;
    assert!(card().await.is_none());
    assert!(!provider_ready(provider_id).await);
    assert_eq!(readiness().await, original_readiness);
    assert!(matches!(
        admit(llm_id).await,
        Err(InferenceError::Unavailable(_))
    ));
    let mut tx = pool.begin().await.unwrap();
    admitted.lock_signed_registry(&mut tx).await.unwrap();
    assert!(matches!(
        admitted.recheck_signed(&mut tx).await,
        Err(InferenceError::Unavailable(_))
    ));
    tx.rollback().await.unwrap();
    configure(
        &editor,
        json!({"is_active":true}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    json_response(
        client
            .get(format!("{providers}/{provider_id}/resources"))
            .bearer_auth(&editor),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    json_response(
        client
            .post(format!("{providers}/test"))
            .bearer_auth(&editor)
            .json(&json!({
                "provider_id":provider_id, "base_url":"https://override.example.invalid/v1",
            })),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    change(&code, "1.1.0", "remove", &host).await;

    let custom = json_response(client.post(&providers).bearer_auth(&editor).json(&json!({
        "name":"Independent custom fixture", "provider_type":"openai_compatible",
        "base_url":"https://independent-custom.example.invalid/v1", "api_key":"synthetic-independent-key",
    })), StatusCode::CREATED).await;
    assert_eq!(custom["catalog_code"], Value::Null);
    let custom_model = model(
        custom["id"].as_i64().unwrap(),
        "independent-custom-chat",
        "chat",
        StatusCode::CREATED,
    )
    .await;
    let custom_admitted = admit(custom_model["id"].as_i64().unwrap() as i32)
        .await
        .unwrap();
    assert_ne!(custom_admitted.provider_id, admitted.provider_id);
    assert!(provider_ready(i64::from(custom_admitted.provider_id)).await);
    assert!(readiness().await);
    assert!(card().await.is_none());
    assert!(matches!(
        admit(llm_id).await,
        Err(InferenceError::Unavailable(_))
    ));
    // The test only invokes local HTTP routes and builds drivers. It never
    // contacts any of the intentionally non-resolving provider endpoints.
    server.abort();
}
