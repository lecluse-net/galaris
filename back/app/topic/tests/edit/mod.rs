use super::*;

#[test]
fn extended_topic_metadata_preserves_text_but_never_plain_credentials() {
    let words = (0..21)
        .map(|i| format!("{}-{i}", "w".repeat(101)))
        .collect::<Vec<_>>();
    let mut keywords = words.clone();
    keywords.push("password=synthetic-secret".to_owned());
    let draft = Draft {
        title: " title ".into(),
        description: format!("{} password=synthetic-secret end", "d".repeat(4_001)),
        keywords,
    }
    .managed()
    .ok()
    .unwrap();
    assert_eq!(draft.title, "title");
    assert!(draft.description.ends_with("password=[redacted] end"));
    assert_eq!(&draft.keywords[..21], words.as_slice());
    assert_eq!(draft.keywords[21], "password=[redacted]");
    let (html, text) = projection_body(&draft, "en").ok().unwrap();
    assert!(
        Draft {
            title: "Test".into(),
            description: "-----BEGIN PRIVATE KEY-----".into(),
            keywords: Vec::new(),
        }
        .managed()
        .is_err()
    );
    assert!(!html.contains("synthetic-secret") && !text.contains("synthetic-secret"));
    for title in [
        "a".repeat(501),
        "invalid\0text".to_owned(),
        " ".to_owned(),
        "password=synthetic-secret".to_owned(),
    ] {
        assert!(
            Draft {
                title,
                description: String::new(),
                keywords: Vec::new()
            }
            .validate()
            .is_err()
        );
    }
}

#[test]
fn normalized_metadata_produces_an_inert_public_projection() {
    let draft = Draft {
        title: " Thème & détails ".into(),
        description: "**Bonjour**\n\n<tag>& second paragraphe".into(),
        keywords: vec![" classe ".into(), "classe".into(), " ".into()],
    }
    .validate()
    .ok()
    .unwrap();
    assert_eq!(draft.keywords, ["classe"]);
    let (html, text) = projection_body(&draft, "fr").ok().unwrap();
    assert_eq!(
        html,
        "<h1>Thème &amp; détails</h1><p><strong>Bonjour</strong></p><p>&lt;tag&gt;&amp; second paragraphe</p><p>Mots-clés: classe</p>"
    );
    assert_eq!(
        text,
        "Thème & détails\nBonjour\n<tag>& second paragraphe\nMots-clés: classe"
    );
}
