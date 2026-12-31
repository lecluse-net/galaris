use std::collections::BTreeMap;
use crate::bridge::azure_speech::catalog::{azure_public_voices, azure_voices};
use super::*;
use axum::{Json, Router, http::HeaderMap, routing::get};

#[tokio::test]
async fn sunoapi_separates_music_and_sounds_and_reads_remaining_credits() {
    let mut provider = provider_admin::preview(&bridge::sunoapi::PROVIDER_PROFILE).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    provider.base_url = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/api/v1/generate/credit",
        get(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer synthetic-key");
            Json(json!({"code":200,"data":"12.5"}))
        }),
    );
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let state = AppState {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused@127.0.0.1:1/unused")
            .unwrap(),
        secure_cookies: false,
        encryption: None,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    assert!(quota(&state, &provider).await.is_err());
    provider.api_key = Some("synthetic-key".into());
    for (capability, kind, ids) in [
        (
            "music_generation",
            "model",
            &["V4", "V4_5", "V4_5PLUS", "V4_5ALL", "V5", "V5_5"][..],
        ),
        ("sound_generation", "service", &["sound:V5"][..]),
    ] {
        let rows = provider_resources::discover(&state, &provider, capability, false)
            .await
            .unwrap();
        assert_eq!(rows.len(), ids.len());
        for (row, id) in rows.iter().zip(ids) {
            assert_eq!(row["id"], *id);
            assert_eq!(row["resource_type"], kind);
            assert_eq!(row["metadata_source"], "provider-catalog");
        }
    }
    let result = quota(&state, &provider).await.unwrap();
    assert_eq!(result["windows"][0]["unit"], "credits");
    assert_eq!(result["windows"][0]["remaining"], 12.5);
    service.abort();
}

#[tokio::test]
async fn elevenlabs_discovers_all_voices_models_and_signed_remaining_credit() {
    use axum::extract::Query;
    let mut provider = provider_admin::preview(&bridge::elevenlabs::PROVIDER_PROFILE).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    provider.base_url = format!("http://{}/v1/", listener.local_addr().unwrap());
    provider.api_key = Some("synthetic-key".into());
    let router=Router::new()
        .route("/v1/models",get(|headers:HeaderMap|async move{
            assert_eq!(headers["content-type"],"application/json");
            assert_eq!(headers["xi-api-key"],"synthetic-key");
            Json(json!([{"model_id":"fixture","can_do_text_to_speech":true,"model_rates":{"character_cost_multiplier":2}},{"model_id":"not-speech"}]))
        }))
        .route("/v2/voices",get(|headers:HeaderMap,Query(query):Query<BTreeMap<String,String>>|async move{
            assert_eq!(headers["xi-api-key"],"synthetic-key");
            assert_eq!(query["page_size"],"100");
            assert_eq!(query["include_total_count"],"false");
            let mut voices=vec![json!({"voice_id":"one","description":"Example","category":"generated","labels":{"age":"adult","text":true,"omit":[]}})];
            if let Some(page)=query.get("next_page_token"){
                assert_eq!(page,"page 2");
                voices.push(json!({"voice_id":"two","name":"Second"}));
            }
            Json(json!({"voices":voices,"has_more":true,"next_page_token":"page 2"}))
        }))
        .route("/v1/user/subscription",get(|headers:HeaderMap|async move{
            assert_eq!(headers["xi-api-key"],"synthetic-key");
            Json(json!({"character_count":12000,"character_limit":10000,"next_character_count_reset_unix":2000000000}))
        }));
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let state = AppState {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused@127.0.0.1:1/unused")
            .unwrap(),
        secure_cookies: false,
        encryption: None,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let rows = provider_resources::discover(&state, &provider, "speech", false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["pricing"]["character_multiplier"], 2);
    assert_eq!(
        rows[1]["description"],
        "Example · generated · age: adult, text: True"
    );
    assert_eq!(rows[2]["id"], "voice:two");
    for (capability, ids) in [
        ("transcription", &["scribe_v2", "scribe_v2_realtime"][..]),
        (
            "music_generation",
            &["music_v1", "music_v2", "music_v2_5"][..],
        ),
        ("sound_generation", &["eleven_text_to_sound_v2"][..]),
    ] {
        let rows = provider_resources::discover(&state, &provider, capability, false)
            .await
            .unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ids
        );
        if capability == "transcription" {
            assert!(rows.iter().all(|row| row["description"].is_string()));
        }
    }
    let result = quota(&state, &provider).await.unwrap();
    let credits = &result["windows"][0];
    assert_eq!(credits["unit"], "credits");
    assert_eq!(credits["remaining"], -2000.0);
    assert_eq!(credits["used_percent"], 120.0);
    assert_eq!(credits["resets_at"], "2033-05-18T03:33:20Z");
    service.abort();
}

#[tokio::test]
async fn azure_public_and_regional_voice_descriptors_have_distinct_sources() {
    let profile = &bridge::azure_speech::PROVIDER_PROFILE;
    assert_eq!(profile.auth_type, "optional_api_key");
    assert_eq!(profile.capabilities, ["speech"]);
    let provider = provider_admin::preview(profile).unwrap();
    assert!(
        profile.adapter.catalog.discover(CatalogRequest {
            base: &provider.base_url, configuration: &provider.configuration,
            key: Some("fixture"), capability: "speech", refresh: false, probe: false,
        })
            .await
            .is_err()
    );
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counter = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router=Router::new()
        .route("/public",get(move |headers:HeaderMap| async move{
            assert_eq!(headers["accept"],"text/html");
            assert!(headers.get("ocp-apim-subscription-key").is_none());
            counter.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
            "fr-FR-AliceNeuralHD, fr-FR-AliceNeuralHD en-US-Noah:DragonHDLatestNeural de-DE-Lena:DragonHDOmniLatestNeural fake fr-FR-8VoiceNeural"
        }))
        .route("/voices/list",get(|headers:HeaderMap| async move{
            assert_eq!(headers["ocp-apim-subscription-key"],"fixture");
            Json(json!([{"ShortName":"fr-FR-AliceNeural","DisplayName":"Alice","LocaleName":"French","StyleList":["cheerful","calm"]},{"Name":"en-US-NoahNeural","Locale":"en-US"},{}]))
        }));
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let cache = PublicVoices::new();
    let url = format!("{base}/public");
    let (first, second) = tokio::join!(
        azure_public_voices(&cache, &url, false),
        azure_public_voices(&cache, &url, false),
    );
    let mut first = first.unwrap();
    first[0]["name"] = json!("changed");
    let second = second.unwrap();
    assert_eq!(second.len(), 3);
    assert_eq!(second[0]["name"], "de-DE-Lena:DragonHDOmniLatestNeural");
    assert_eq!(second[1]["description"], "Catalogue public · en-US");
    assert_eq!(second[2]["metadata_source"], "public-catalog");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(azure_public_voices(&cache, &url, true).await.unwrap(), second);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let voices = azure_voices(&base, "fixture").await.unwrap();
    assert_eq!(voices.len(), 2);
    assert_eq!(voices[0]["id"], "voice:fr-FR-AliceNeural");
    assert_eq!(voices[0]["description"], "French · cheerful, calm");
    assert_eq!(voices[0]["name"], "Alice");
    assert_eq!(voices[1]["name"], "en-US-NoahNeural");
    assert_eq!(voices[1]["metadata_source"], "provider");
    assert_eq!(voices[1]["resource_type"], "voice");
    service.abort();
}

#[tokio::test]
async fn deepseek_reads_signed_balances_and_chat_models_from_the_authorized_connection() {
    let profile = &bridge::deepseek::PROVIDER_PROFILE;
    let mut provider = provider_admin::preview(profile).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    provider.base_url = format!("http://{}/gateway/v1/", listener.local_addr().unwrap());
    let router = Router::new()
        .route(
            "/gateway/v1/models",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-deepseek-key");
                Json(json!({"data":[{"id":"deepseek-v4-pro"}]}))
            }),
        )
        .route(
            "/gateway/user/balance",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-deepseek-key");
                Json(json!({"balance_infos":[
                    {"currency":"USD","total_balance":"-0.25"},
                    {"currency":"EUR","total_balance":7},
                    {"currency":"CNY","total_balance":"NaN"},
                    {"currency":"CNY","total_balance":0}
                ]}))
            }),
        );
    let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let state = AppState {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused@127.0.0.1:1/unused")
            .unwrap(),
        secure_cookies: false,
        encryption: None,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    assert!(quota(&state, &provider).await.is_err());
    provider.api_key = Some("synthetic-deepseek-key".into());
    let models = provider_resources::discover_live(&state, &provider, "chat")
        .await
        .unwrap();
    assert_eq!(models[0]["id"], "deepseek-v4-pro");
    let value = quota(&state, &provider).await.unwrap();
    assert_eq!(value["scope"], "account");
    assert_eq!(value["windows"].as_array().unwrap().len(), 2);
    for (i, (unit, remaining)) in [("USD", -0.25), ("CNY", 0.0)].into_iter().enumerate() {
        let window = &value["windows"][i];
        assert_eq!(window["unit"], unit);
        assert_eq!(window["remaining"], remaining);
        assert!(window["limit"].is_null() && window["used_percent"].is_null());
    }
    assert!(!value.to_string().contains("synthetic-deepseek-key"));
    service.abort();
}
