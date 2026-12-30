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
