use serde::Deserialize;

use super::*;

#[derive(Deserialize)]
struct Input {
    id: String,
    profile: String,
    html: String,
}

#[derive(Deserialize, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Ok(String),
    Error(String),
}

#[derive(Deserialize)]
struct Reference {
    id: String,
    parsed: Outcome,
    normalized: Outcome,
    image_references: Option<BTreeSet<String>>,
}

#[test]
fn editorial_fragment_agrees_with_pinned_python_reference() {
    let input: Vec<Input> = serde_json::from_str(include_str!("fixtures/corpus.json")).unwrap();
    let reference: Vec<Reference> =
        serde_json::from_str(include_str!("fixtures/reference.json")).unwrap();
    assert_eq!(input.len(), reference.len());
    for (input, reference) in input.into_iter().zip(reference) {
        assert_eq!(input.id, reference.id);
        let profile = match input.profile.as_str() {
            "document" => Profile::Document,
            "rich-text" => Profile::RichText,
            name => panic!("unknown fixture profile {name}"),
        };
        let actual = match parse_fragment(&input.html, profile, true) {
            Ok(fragment) => {
                if let Some(references) = &reference.image_references {
                    assert_eq!(
                        &fragment.image_references().unwrap(),
                        references,
                        "{}",
                        input.id
                    );
                }
                Outcome::Ok(fragment.serialize_source())
            }
            Err(error) => Outcome::Error(error.to_string()),
        };
        assert_eq!(actual, reference.parsed, "{}", input.id);
        let actual = match normalize_fragment(&input.html, profile, true) {
            Ok(html) => {
                let idempotent = normalize_fragment(&html, profile, true).unwrap();
                assert_eq!(idempotent, html, "normalize again: {}", input.id);
                if let Some(references) = &reference.image_references {
                    let normalized = parse_fragment(&html, profile, true).unwrap();
                    assert_eq!(
                        &normalized.image_references().unwrap(),
                        references,
                        "normalize refs: {}",
                        input.id
                    );
                }
                Outcome::Ok(html)
            }
            Err(error) => Outcome::Error(error.to_string()),
        };
        assert_eq!(actual, reference.normalized, "normalize: {}", input.id);
    }
}

#[test]
fn strict_lexical_stage_limits_structure_and_latex_independently_of_byte_policy() {
    let deep = format!("{}contents{}", "<p>".repeat(65), "</p>".repeat(65));
    let many = "<br>".repeat(50_001);
    let latex = format!("<p data-math=\"block\">{}</p>", "é".repeat(10_001));
    let bytes = "é".repeat(1_000_001);
    for (source, error) in [
        (&deep, "Editorial structure exceeds its limit."),
        (&many, "Editorial structure exceeds its limit."),
        (&latex, "An equation exceeds its character limit."),
    ] {
        for profile in [Profile::Document, Profile::RichText] {
            assert_eq!(
                parse_fragment(source, profile, false)
                    .err()
                    .unwrap()
                    .to_string(),
                error
            );
        }
    }
    assert_eq!(
        parse_fragment(&bytes, Profile::RichText, true)
            .err()
            .unwrap()
            .to_string(),
        "Serialized HTML exceeds its byte limit."
    );
    assert!(parse_fragment(&bytes, Profile::Document, true).is_ok());
    assert!(parse_fragment(&bytes, Profile::RichText, false).is_ok());
    let visible = "é".repeat(500_001);
    assert_eq!(
        normalize_fragment(&visible, Profile::RichText, true)
            .unwrap_err()
            .to_string(),
        "Visible text exceeds its character limit."
    );
    assert!(normalize_fragment(&visible, Profile::Document, true).is_ok());
}

#[test]
fn project_cards_retain_the_uri_without_a_cached_title() {
    for uri in ["galaris://project/51", "galaris://task/51", "galaris://project_task/51"] {
        let source = format!(r#"<blockquote class="galaris-link-card"><p><a href="{uri}" title="Private">Private</a></p><p>Private status</p></blockquote>"#);
        for profile in [Profile::Document, Profile::RichText] {
            let value = normalize_fragment(&source, profile, true).unwrap();
            assert!(value.contains(uri));
            assert!(!value.contains("Private"));
            assert_eq!(normalize_fragment(&value, profile, true).unwrap(), value);
        }
    }
}
