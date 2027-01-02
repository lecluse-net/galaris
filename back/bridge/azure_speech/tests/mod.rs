use super::*;
#[test]
fn azure_uses_the_selected_voice_locale_and_escaped_prosody() {
    let text = r#"A < B & "C" > 'D'"#;
    let xml = ssml(
        "fr-FR-AliceNeural",
        text,
        SpeechOptions {
            voice: "voice:de-DE-LenaNeural",
            language: "de-AT",
            speed: 1.125,
            pitch: -1.5,
        },
    )
    .unwrap();
    assert_eq!(
        xml,
        r#"<speak version="1.0" xml:lang="de-AT"><voice name="de-DE-LenaNeural"><prosody rate="+12%" pitch="-1.5st">A &lt; B &amp; &quot;C&quot; &gt; &#x27;D&#x27;</prosody></voice></speak>"#
    );
    let xml = ssml(
        "OtherVoice",
        text,
        SpeechOptions {
            speed: 0.25,
            pitch: 2.0,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(xml.contains(r#"xml:lang="en-US""#) && xml.contains(r#"rate="-75%" pitch="+2st""#));
    assert!(ssml("", "empty voice", Default::default()).is_none());
    let region = format!("west-{}", "a".repeat(45));
    assert!(
        endpoint(
            PROVIDER_PROFILE.base_url,
            &serde_json::json!({"region":region})
        )
        .unwrap()
        .contains(&region)
    );
    assert!(
        ssml(
            "Voice",
            text,
            SpeechOptions {
                speed: 4.1,
                pitch: 21.0,
                ..Default::default()
            }
        )
        .is_some()
    );
    for region in ["", "west.example", "evil/path", "other:user@host"] {
        assert!(
            endpoint(
                PROVIDER_PROFILE.base_url,
                &serde_json::json!({"region":region})
            )
            .is_none()
        );
    }
}

#[tokio::test]
async fn azure_public_and_regional_voice_descriptors_have_distinct_sources() {
    use super::catalog::{azure_public_voices, azure_voices};
    use crate::app::llm::provider_specialized::PublicVoices;
    use axum::{Json, Router, http::HeaderMap, routing::get};
    use serde_json::json;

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
