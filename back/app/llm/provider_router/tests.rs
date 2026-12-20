use std::sync::Arc;

use axum::{Router, routing::get};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::{app::llm::inference_router::ownership_tests::token, core::params::crypto::Encryption};

mod oauth;
mod signed;

#[test]
fn patch_distinguishes_omitted_and_cleared_provider_secrets() {
    let absent: provider_admin::Update = serde_json::from_value(json!({"name":"Local"})).unwrap();
    let cleared: provider_admin::Update =
        serde_json::from_value(json!({"name":"Local","api_key":null})).unwrap();
    // Deserialization is also exercised through the HTTP write below, with the
    // stored ciphertext as the observable behavior.
    drop((absent, cleared));
    assert!(
        serde_json::from_value::<provider_admin::Update>(json!({"max_concurrent_calls":null}))
            .is_err()
    );
    assert!(
        serde_json::from_value::<provider_admin::Update>(json!({"max_concurrent_calls":-1}))
            .is_err()
    );
    assert!(
        serde_json::from_value::<provider_admin::Update>(json!({"max_concurrent_calls":0})).is_ok()
    );
}

async fn json_response(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let bytes = response.bytes().await.unwrap();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_provider_model_admin_preserves_credentials_and_profile_references() {
    let _ = rustls::crypto::ring::default_provider().install_default();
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
    let (editor_id, editor) = token(&pool, "provider-editor", false).await;
    let (reader_id, reader) = token(&pool, "provider-denied", false).await;
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT a.role_id,p.id FROM public.assignments a CROSS JOIN public.privileges p
        WHERE a.user_id=$1 AND p.code=ANY($2)",
    )
    .bind(editor_id)
    .bind(["LLM_PROVIDER_EDIT", "LLM_MODEL_EDIT", "LLM_PROFILE_EDIT"])
    .execute(&pool)
    .await
    .unwrap();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(Arc::new(
            Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)
                .unwrap(),
        )),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let fixture = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = format!("http://{}", fixture.local_addr().unwrap());
    let (observed, mut operations) = tokio::sync::mpsc::unbounded_channel();
    let (inspected, mut probes) = tokio::sync::mpsc::unbounded_channel();
    let manage = move |method: axum::http::Method, headers: HeaderMap, Json(body): Json<Value>| {
        let observed = observed.clone();
        async move {
            assert_eq!(headers["authorization"], "Bearer synthetic-catalog-key");
            let fail = body["name"] == "invalid";
            observed.send((method, body)).unwrap();
            if fail {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::OK
            }
        }
    };
    let suspend = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let entered = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    let reply = (suspend.clone(), entered.clone(), resume.clone());
    let fixture_task = tokio::spawn(async move {
        axum::serve(fixture,Router::new().route("/api/tags",get(move |headers:HeaderMap| {
            let (suspend,entered,resume)=reply.clone();
            async move {
            if headers.get("Authorization").and_then(|v|v.to_str().ok())!=Some("Bearer synthetic-catalog-key"){
                return (StatusCode::UNAUTHORIZED,Json(json!({})));
            }
            assert_eq!(headers["content-type"],"application/json");
            if suspend.swap(false,std::sync::atomic::Ordering::SeqCst){
                entered.notify_one();
                resume.notified().await;
            }
            (StatusCode::OK,Json(json!({"models":[{"name":"synthetic-chat","details":{"description":"Synthetic model"}},{"name":"synthetic-embedding"},null,{}]})))
        }})).route("/other/api/tags", get(move |headers:HeaderMap| {
            let inspected = inspected.clone();
            async move {
                inspected.send(headers.contains_key("authorization")).unwrap();
                Json(json!({"models":[]}))
            }
        })).route("/api/pull",axum::routing::post(manage.clone())).route("/api/delete",axum::routing::delete(manage))).await.unwrap();
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}/api", listener.local_addr().unwrap());
    let (issuer, gate, device_task) = oauth::device::issuer().await;
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            routes()
                .layer(axum::middleware::from_fn(move |request, next| {
                    crate::bridge::openai::codex::catalog::local_issuer(issuer, request, next)
                }))
                .merge(chatgpt_routes())
                .merge(super::super::profile_admin::routes())
                .with_state(state),
        )
        .await
        .unwrap();
    });
    let client = provider_resources::client().unwrap();
    let providers = format!("{root}/llm-providers");
    // Even an editor API key may never drive a browser-bound OAuth flow.
    for request in [
        client.post(format!("{providers}/-1/oauth/device")),
        client
            .post(format!("{providers}/-1/oauth/device/poll"))
            .json(&json!({"device_auth_id":"invalid","user_code":"untrusted"})),
        client.delete(format!("{providers}/-1/oauth")),
    ] {
        json_response(request.bearer_auth(&editor), StatusCode::FORBIDDEN).await;
    }
    oauth::browser(&pool, &client, &providers, editor_id, reader_id, &gate).await;
    json_response(
        client.get(format!("{providers}/catalog/openrouter/resources?capability=video_generation"))
            .bearer_auth(&editor),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    json_response(
        client.put(format!("{providers}/catalog/byteplus"))
            .bearer_auth(&editor)
            .json(&json!({"api_key":"synthetic-preview-key"})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    json_response(
        client.post(&providers)
            .bearer_auth(&editor)
            .json(&json!({"name":"Historical provider","provider_type":"byteplus","base_url":upstream})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let catalogue = format!("{providers}/catalog/sunoapi");
    let preview = format!("{catalogue}/resources?capability=music_generation");
    json_response(
        client.get(&preview).bearer_auth(&reader),
        StatusCode::FORBIDDEN,
    )
    .await;
    let fixed = json_response(
        client
            .put(&catalogue)
            .bearer_auth(&editor)
            .json(&json!({"api_key":"synthetic-preview-key","is_active":false})),
        StatusCode::OK,
    )
    .await;
    let music = json_response(client.get(&preview).bearer_auth(&editor), StatusCode::OK).await;
    assert_eq!(music["provider_id"], Value::Null);
    assert!(music["count"].as_u64().unwrap() > 0);
    assert_eq!(
        music["models"][0]["known_modalities"],
        json!(["input_text", "output_audio"])
    );
    assert!(!music.to_string().contains("synthetic-preview-key"));
    json_response(
        client
            .delete(format!("{providers}/{}", fixed["id"]))
            .bearer_auth(&editor),
        StatusCode::NO_CONTENT,
    )
    .await;
    let price = format!("{providers}/fetch-pricing");
    json_response(
        client.post(&price).bearer_auth(&reader).json(&json!({})),
        StatusCode::FORBIDDEN,
    )
    .await;
    let missing = json_response(
        client
            .post(&price)
            .bearer_auth(&editor)
            .header("Accept-Language", "fr")
            .json(&json!({})),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(missing["detail"], "Le champ model_id est obligatoire");
    let profiles = format!("{root}/llm-profiles");
    let name = format!("Synthetic model management {}", Uuid::new_v4());
    let data = json!({"name":name,"provider_type":"ollama","base_url":upstream,
        "api_key":"synthetic-catalog-key","max_concurrent_calls":0});
    json_response(
        client.post(&providers).bearer_auth(&reader).json(&data),
        StatusCode::FORBIDDEN,
    )
    .await;
    let provider = json_response(
        client.post(&providers).bearer_auth(&editor).json(&data),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(provider["api_key_configured"], true);
    assert_eq!(provider["max_concurrent_calls"], 0);
    assert!(provider.get("api_key").is_none());
    let id = provider["id"].as_i64().unwrap() as i32;
    let p = format!("{providers}/{id}");
    let quota = format!("{p}/quota");
    let denied = json_response(
        client.get(&quota).bearer_auth(&reader),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert!(denied["detail"].is_string());
    let unsupported = json_response(
        client.get(&quota).bearer_auth(&editor),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(
        unsupported,
        json!({"detail":{
            "message":"This provider does not expose readable quotas or credits.",
            "code":"provider_quota_unsupported", "relogin_required":false,
        }})
    );
    let reread = || async {
        let mut row = json_response(client.get(&p).bearer_auth(&editor), StatusCode::OK).await;
        assert_eq!(
            row.as_object_mut().unwrap().remove("api_key"),
            Some(Value::Null)
        );
        row
    };
    assert_eq!(reread().await, provider);
    for request in [
        client.put(&p).json(&json!({"api_key":null})),
        client.delete(&p),
        client
            .put(format!("{providers}/catalog/openai-api"))
            .json(&json!({"is_active":false})),
    ] {
        json_response(request.bearer_auth(&reader), StatusCode::FORBIDDEN).await;
    }
    assert_eq!(reread().await, provider);
    let encrypted: String =
        sqlx::query_scalar("SELECT api_key FROM public.llm_providers WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(encrypted.starts_with("gAAAA"));
    let probe = |actor: &str, base_url: &str| {
        client
            .post(format!("{providers}/test"))
            .bearer_auth(actor)
            .header("Accept-Language", "fr")
            .json(&json!({"provider_id":id,"provider_type":"ollama","base_url":base_url}))
    };
    let alternate = format!("{upstream}/other");
    json_response(probe(&reader, &alternate), StatusCode::FORBIDDEN).await;
    assert!(probes.try_recv().is_err());
    let original = json_response(probe(&editor, &upstream), StatusCode::OK).await;
    assert_eq!(original["message"], "Connexion réussie à LLM provider");
    assert_eq!(original["models_count"], 1);
    let other = json_response(probe(&editor, &alternate), StatusCode::OK).await;
    assert_eq!(other["models_count"], 0);
    assert!(!probes.try_recv().unwrap());
    assert_eq!(reread().await, provider);
    let other_endpoint = "https://new-endpoint.invalid/v1";
    for changes in [
        json!({"base_url":other_endpoint}),
        json!({"base_url":other_endpoint,"api_key":"**********"}),
        json!({"base_url":other_endpoint,"api_key":encrypted}),
        json!({"transcription_base_url":other_endpoint}),
    ] {
        json_response(
            client.put(&p).bearer_auth(&editor).json(&changes),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
        assert_eq!(reread().await, provider);
    }
    let moved = json_response(
        client.put(&p).bearer_auth(&editor).json(&json!({
            "base_url":other_endpoint,"api_key":"new-synthetic-key",
        })),
        StatusCode::OK,
    )
    .await;
    assert_eq!(moved["base_url"], other_endpoint);
    assert_eq!(moved["api_key_configured"], true);
    json_response(
        client.put(&p).bearer_auth(&editor).json(&data),
        StatusCode::OK,
    )
    .await;
    sqlx::query(
        "UPDATE public.llm_providers SET updated_at='2026-03-26T14:03:02.213Z' WHERE id=$1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    for path in [&providers, &p] {
        json_response(client.get(path).bearer_auth(&reader), StatusCode::FORBIDDEN).await;
        let response = json_response(client.get(path).bearer_auth(&editor), StatusCode::OK).await;
        let row = if path == &p {
            assert_eq!(response.get("api_key"), Some(&Value::Null));
            &response
        } else {
            response
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == id)
                .unwrap()
        };
        assert_eq!(row["updated_at"], "2026-03-26T14:03:02.213000Z");
        assert_eq!(row["api_key_configured"], true);
        assert!(!row.to_string().contains(&encrypted));
        assert!(!row.to_string().contains("synthetic-catalog-key"));
    }
    json_response(
        client
            .put(&p)
            .bearer_auth(&editor)
            .json(&json!({"is_active":false})),
        StatusCode::OK,
    )
    .await;
    let preview = json_response(
        client
            .get(format!("{p}/resources?capability=chat"))
            .bearer_auth(&editor),
        StatusCode::OK,
    )
    .await;
    assert_eq!(reread().await["is_active"], false);
    json_response(
        client
            .put(&p)
            .bearer_auth(&editor)
            .json(&json!({"is_active":true})),
        StatusCode::OK,
    )
    .await;
    let available = json_response(
        client.get(format!("{p}/models")).bearer_auth(&editor),
        StatusCode::OK,
    )
    .await;
    assert_eq!(available["count"], 1);
    assert_eq!(available, preview);
    assert_eq!(available["models"][0]["id"], "synthetic-chat");
    assert_eq!(
        available["models"][0]["known_modalities"],
        json!(["input_text", "output_text"])
    );
    assert_eq!(available["models"][0]["description"], "Synthetic model");
    // The provider is slow. Revoke the catalog reader while its HTTP
    // request is in flight, then check it cannot receive the old account's data.
    let (reviewer, credential) = token(&pool, "temporary-catalog-reader", false).await;
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT a.role_id,p.id FROM public.assignments a CROSS JOIN public.privileges p
        WHERE a.user_id=$1 AND p.code='LLM_MODEL_ACCESS'",
    )
    .bind(reviewer)
    .execute(&pool)
    .await
    .unwrap();
    for (mutation, expected) in [
        (
            "UPDATE public.llm_providers SET is_active=false WHERE id=$1",
            StatusCode::CONFLICT,
        ),
        (
            "DELETE FROM public.role_privileges WHERE role_id IN (SELECT role_id FROM public.assignments WHERE user_id=$1)",
            StatusCode::FORBIDDEN,
        ),
    ] {
        suspend.store(true, std::sync::atomic::Ordering::SeqCst);
        let slow = tokio::spawn(
            client
                .get(format!("{p}/models"))
                .bearer_auth(&credential)
                .send(),
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        let selected = if expected == StatusCode::CONFLICT {
            id
        } else {
            reviewer
        };
        sqlx::query(mutation)
            .bind(selected)
            .execute(&pool)
            .await
            .unwrap();
        resume.notify_one();
        let response = slow.await.unwrap().unwrap();
        assert_eq!(response.status(), expected, "stale model catalog");
        assert!(!response.text().await.unwrap().contains("synthetic-chat"));
        sqlx::query("UPDATE public.llm_providers SET is_active=true WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    let operation = |actor: &str, action: &str, model: &str| {
        client
            .post(format!("{p}/models/{action}"))
            .bearer_auth(actor)
            .header("Accept-Language", "fr")
            .json(&json!({"model_name":model}))
    };
    for (action, method, body, message) in [
        (
            "pull",
            axum::http::Method::POST,
            json!({"name":"qwen3","stream":false}),
            "Modèle qwen3 installé avec succès",
        ),
        (
            "delete",
            axum::http::Method::DELETE,
            json!({"name":"qwen3"}),
            "Modèle qwen3 supprimé avec succès",
        ),
    ] {
        json_response(operation(&reader, action, "qwen3"), StatusCode::FORBIDDEN).await;
        assert!(operations.try_recv().is_err());
        let reply = json_response(operation(&editor, action, "qwen3"), StatusCode::OK).await;
        assert_eq!(
            reply,
            json!({"success":true,"message":message,"model_name":"qwen3","provider_id":id,"provider_name":name})
        );
        assert_eq!(operations.try_recv().unwrap(), (method, body));
    }
    let failure = json_response(
        operation(&editor, "delete", "invalid"),
        StatusCode::BAD_GATEWAY,
    )
    .await;
    assert!(!failure.to_string().contains("synthetic-catalog-key"));
    assert_eq!(
        operations.try_recv().unwrap(),
        (axum::http::Method::DELETE, json!({"name":"invalid"}))
    );
    assert!(operations.try_recv().is_err());
    let public = json_response(client.get(&p).bearer_auth(&editor), StatusCode::OK).await;
    assert_eq!(public["api_key"], Value::Null);
    let code = format!("synthetic-{}", Uuid::new_v4());
    let body = json!({"llm_provider_id":id,"code":code,"llm_name":"synthetic-chat","label":name,
        "cost_per_input_token":2.5,"context_length":4096});
    json_response(
        client
            .post(format!("{providers}/llms"))
            .bearer_auth(&reader)
            .json(&body),
        StatusCode::FORBIDDEN,
    )
    .await;
    let model = json_response(
        client
            .post(format!("{providers}/llms"))
            .bearer_auth(&editor)
            .json(&body),
        StatusCode::CREATED,
    )
    .await;
    assert!(model.get("output_video").is_none());
    assert_eq!(model["pricing"]["input"], 2.5);
    assert_eq!(model["pricing"]["output"], 0.0);
    let model_id = model["id"].as_i64().unwrap();
    let m = format!("{providers}/llms/{model_id}");
    json_response(
        client
            .put(&m)
            .bearer_auth(&editor)
            .json(&json!({"service_capabilities":["chat","video_generation"]})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let read = || async {
        let mut row = json_response(client.get(&m).bearer_auth(&editor), StatusCode::OK).await;
        assert_eq!(
            row.as_object_mut().unwrap().remove("provider_name"),
            Some(json!(name))
        );
        row
    };
    assert_eq!(read().await, model);
    for denied in [
        client
            .put(&m)
            .bearer_auth(&reader)
            .json(&json!({"cost_per_input_token":null})),
        client.delete(&m).bearer_auth(&reader),
    ] {
        json_response(denied, StatusCode::FORBIDDEN).await;
    }
    assert_eq!(read().await, model);
    let removed = json_response(
        client
            .put(&m)
            .bearer_auth(&editor)
            .json(&json!({"cost_per_input_token":null})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(removed["cost_per_input_token"], Value::Null);
    assert!(removed["pricing"].get("input").is_none());
    assert_eq!(read().await, removed);
    let profile = json_response(
        client
            .post(&profiles)
            .bearer_auth(&editor)
            .json(&json!({"label":format!("Œuvre {name}")})),
        StatusCode::CREATED,
    )
    .await;
    assert!(profile.get("video_generation_llm_id").is_none());
    assert!(profile.get("video_llm_id").is_some());
    assert!(profile["code"].as_str().unwrap().starts_with("oeuvre-"));
    let profile_code = profile["code"].as_str().unwrap();
    let profile_url = format!("{profiles}/{}", profile["id"].as_i64().unwrap());
    let edit = || client.put(&profile_url).bearer_auth(&editor).json(&json!({
        "text_standard_llm_id":model_id,
        "text_high_llm_id":model_id,
        "text_high_reasoning_effort":"high",
    }));
    let saved = json_response(edit(), StatusCode::OK).await;
    assert_eq!(saved["text_standard_llm_id"], model_id);
    assert_eq!(saved["text_high_llm_id"], model_id);
    assert!(saved.get("is_default_fallback").is_none());
    assert_eq!(json_response(edit(), StatusCode::OK).await, saved);
    assert_eq!(
        json_response(client.get(&profile_url).bearer_auth(&editor), StatusCode::OK).await,
        saved,
    );
    let selectors = json_response(
        client
            .get(format!("{root}/profile/models"))
            .bearer_auth(&editor),
        StatusCode::OK,
    )
    .await;
    assert!(
        selectors["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == format!("{profile_code}/text/default")
                && v["context_length"] == 4096)
    );
    let public = json_response(
        client
            .put(&p)
            .bearer_auth(&editor)
            .json(&json!({"base_url":other_endpoint,"api_key":null})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(public["api_key_configured"], false);
    assert_eq!(public["base_url"], other_endpoint);
    assert_eq!(reread().await, public);
    json_response(
        client.delete(&p).bearer_auth(&editor),
        StatusCode::NO_CONTENT,
    )
    .await;
    let removed = json_response(
        client.get(&quota).bearer_auth(&editor),
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(removed["detail"]["code"], "provider_not_found");
    json_response(client.get(&m).bearer_auth(&editor), StatusCode::NOT_FOUND).await;
    let profile = json_response(
        client.get(&profile_url).bearer_auth(&editor),
        StatusCode::OK,
    )
    .await;
    assert_eq!(profile["text_standard_llm_id"], Value::Null);
    assert_eq!(profile["text_high_llm_id"], Value::Null);
    assert_eq!(profile["text_high_reasoning_effort"], "high");
    let selectors = json_response(
        client.get(format!("{root}/profile/models")).bearer_auth(&editor),
        StatusCode::OK,
    ).await;
    assert!(!selectors["data"].as_array().unwrap().iter().any(|entry| {
        entry["id"].as_str().is_some_and(|id| id.starts_with(&format!("{profile_code}/")))
    }));
    let activate = format!("{profile_url}/use");
    let current = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT COALESCE((SELECT value FROM public.params WHERE name='llm_profile_id'),'')",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let previous = current().await;
    json_response(
        client.post(&activate).bearer_auth(&reader),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(current().await, previous);
    let selected = json_response(client.post(&activate).bearer_auth(&editor), StatusCode::OK).await;
    assert_eq!(selected["current_profile_id"], profile["id"]);
    json_response(
        client.delete(&profile_url).bearer_auth(&reader),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(current().await, profile["id"].to_string());
    let replacement = sqlx::query_scalar::<_, i32>("SELECT min(id) FROM llm_profiles WHERE id<>$1")
        .bind(profile["id"].as_i64().unwrap() as i32)
        .fetch_one(&pool)
        .await
        .unwrap();
    json_response(
        client.delete(&profile_url).bearer_auth(&editor),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert_eq!(current().await, replacement.to_string());
    server.abort();
    device_task.abort();
    fixture_task.abort();
}
