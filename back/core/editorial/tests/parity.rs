use galaris_editorial::{
    Error, Format, HistoricalLinkPolicy, MAX_RICH_TEXT_HTML_BYTES, Profile,
    convert_historical_markdown, convert_historical_markdown_once, convert_legacy_markdown,
    convert_to_html, normalize_html, visible_stored_document_text, visible_text,
};
use serde_json::{Value, json};

fn observe(case: &Value) -> Result<Value, Error> {
    let source = case["source"].as_str().unwrap();
    let profile = match case["profile"].as_str() {
        Some("document") => Profile::Document,
        _ => Profile::RichText,
    };
    let (html, warnings) = match case["operation"].as_str().unwrap() {
        "normalize" => (normalize_html(source, profile, true)?, vec![]),
        "convert" => {
            let format = match case["media_type"].as_str() {
                Some("text/plain") => Format::PlainText,
                Some("text/markdown") => Format::Markdown,
                Some("text/html") => Format::Html,
                _ => panic!("unsupported corpus media type"),
            };
            (convert_to_html(source, format, profile, true)?, vec![])
        }
        "legacy_markdown" => {
            let converted = convert_legacy_markdown(source, profile)?;
            (converted.html, converted.warnings)
        }
        "visible" => return Ok(json!({
            "text": visible_text(source, false)?, "text_with_links": visible_text(source, true)?,
        })),
        _ => panic!("unsupported corpus operation"),
    };
    assert_eq!(normalize_html(&html, profile, true)?, html, "{}", case["id"]);
    Ok(json!({
        "html": html, "text": visible_text(&html, false)?,
        "text_with_links": visible_text(&html, true)?, "warnings": warnings,
    }))
}

#[test]
fn shared_python_oracle_matches_editorial_contract() {
    let corpus: Value = serde_json::from_str(include_str!("../../util/tests/editorial_runtime_parity.json")).unwrap();
    let mut mismatches = Vec::new();
    for case in corpus["cases"].as_array().unwrap() {
        // Credential redaction belongs to Memory, not to the HTML contract.
        if case["operation"] == "redact" {
            continue;
        }
        let observed = match observe(case) {
            Ok(result) => result,
            Err(Error::Invalid(message)) => json!({"error":"RichTextError", "message":message}),
            Err(Error::Unsupported(message)) => json!({"unsupported":message}),
        };
        if observed != case["expected"] {
            mismatches.push(format!("{}\nexpected {}\nactual   {observed}", case["id"], case["expected"]));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n\n"));
}

#[test]
fn legacy_fixtures_match_task_oracle() {
    let corpus: Value = serde_json::from_str(include_str!("task_legacy_editorial_parity.json")).unwrap();
    for case in corpus.as_array().unwrap() {
        let content = case["source"].as_str().unwrap();
        let profile = Profile::RichText;
        let media = case["media_type"].as_str().unwrap();
        let actual = match media {
            "text/plain" => convert_to_html(content, Format::PlainText, profile, true).map(|html| (html, vec![])),
            "text/x-markdown" => convert_to_html(content, Format::Markdown, profile, true).map(|html| (html, vec![])),
            "text/markdown" => convert_legacy_markdown(content, profile).map(|result| (result.html, result.warnings)),
            media => panic!("unrecognized historical Task profile {media}"),
        }.and_then(|(html, warnings)| {
            // The literal path already emits the final stable paragraphs.
            // For Markdown, verify the Task model's extra normalization too.
            let html = if media == "text/plain" { html } else { normalize_html(&html, profile, true)? };
            Ok(json!({"html": html, "warnings": warnings}))
        }).unwrap_or_else(|error| json!({"error": error.to_string()}));
        assert_eq!(actual, case["expected"], "{}", case["id"]);
    }
}

#[test]
fn task_markdown_converts_the_historical_corpus_without_a_grammar_whitelist() {
    let corpus: Value = serde_json::from_str(include_str!("task_legacy_editorial_parity.json")).unwrap();
    for case in corpus.as_array().unwrap().iter().filter(|case| case["media_type"] != "text/plain") {
        let links = if case["media_type"] == "text/markdown" {
            HistoricalLinkPolicy::RepairLegacyLinkLabels
        } else {
            HistoricalLinkPolicy::Strict
        };
        let actual = convert_historical_markdown(case["source"].as_str().unwrap(), links)
            .map(|result| json!({"html": result.html, "warnings": result.warnings}))
            .unwrap_or_else(|error| json!({"error": error.to_string()}));
        assert_eq!(actual, case["expected"], "{}", case["id"]);
    }
}

#[test]
fn previously_deferred_historical_markdown_matches_the_python_conversion() {
    let corpus: Value = serde_json::from_str(include_str!("historical_markdown_compatibility.json")).unwrap();
    for case in corpus.as_array().unwrap() {
        let links = if case["media_type"] == "text/markdown" {
            HistoricalLinkPolicy::RepairLegacyLinkLabels
        } else {
            HistoricalLinkPolicy::Strict
        };
        let observed = convert_historical_markdown(case["source"].as_str().unwrap(), links)
            .map(|result| json!({"html": result.html, "warnings": result.warnings}))
            .unwrap_or_else(|error| json!({"error": error.to_string()}));
        assert_eq!(observed, case["expected"], "{}", case["id"]);
    }
}

#[test]
fn historic_block_limits_match_the_python_agent_profile() {
    let corpus: Value = serde_json::from_str(include_str!("historical_nesting_parity.json")).unwrap();
    for case in corpus.as_array().unwrap() {
        let links = if case["media_type"] == "text/markdown" {
            HistoricalLinkPolicy::RepairLegacyLinkLabels
        } else {
            HistoricalLinkPolicy::Strict
        };
        let got = convert_historical_markdown_once(case["source"].as_str().unwrap(), links);
        let actual = got.map(|result| json!({"html": result.html, "warnings": result.warnings}))
            .unwrap_or_else(|error| json!({"error": error.to_string()}));
        assert_eq!(actual, case["expected"], "{}", case["id"]);
    }
}

#[test]
fn historic_spelling_does_not_weaken_live_html_or_the_strict_markdown_dialect() {
    assert!(matches!(normalize_html("<p>A\u{1c}B</p>", Profile::RichText, true), Err(Error::Unsupported(_))));
    assert!(matches!(normalize_html("<p>unfinished", Profile::RichText, true), Err(Error::Invalid(_))));
    let strict = HistoricalLinkPolicy::Strict;
    assert!(matches!(convert_historical_markdown("[Old folder](document://folders/)", strict), Err(Error::Invalid(_))));
    assert!(matches!(convert_historical_markdown("![Image](https://a.example.test/f.png)", strict), Err(Error::Invalid(_))));
    assert_eq!(
        convert_historical_markdown("<https://a.example.test/caf%C3%A9%20x%2Fz>", strict).unwrap().html,
        "<p><a href=\"https://a.example.test/caf%C3%A9%20x%2Fz\">https://a.example.test/café x%2Fz</a></p>",
    );
    assert_eq!(
        convert_historical_markdown("[IDN](https://pE\u{301}pite.example.test)", strict).unwrap().html,
        "<p><a>IDN</a></p>",
    );
    assert_eq!(
        convert_historical_markdown("<https://a.example.test/%00x>", strict).unwrap().html,
        "<p><a href=\"https://a.example.test/%00x\">https://a.example.test/x</a></p>",
    );
}

#[test]
fn historical_spelling_stays_local_and_table_limits_apply_to_tables() {
    for links in [HistoricalLinkPolicy::RepairLegacyLinkLabels, HistoricalLinkPolicy::Strict] {
        for href in ["https://:@example.test/", "mailto:///"] {
            let html = format!("<p><a href=\"{href}\">Preserved</a></p>");
            assert_eq!(convert_historical_markdown(&format!("[Preserved]({href})"), links).unwrap().html, html);
            assert!(matches!(normalize_html(&html, Profile::RichText, true), Err(Error::Invalid(_))), "{href}");
        }
        let excessive_padding = format!("|{}\n|{}\n{}", " A |".repeat(256), " --- |".repeat(256), "row\n".repeat(300));
        assert!(matches!(convert_historical_markdown(&excessive_padding, links), Err(Error::Invalid(_))));
        let literal_punctuation = format!("Not a delimiter - {}\n{}", "|".repeat(256), "Prose.\n".repeat(300));
        assert!(convert_historical_markdown(&literal_punctuation, links).unwrap().html.ends_with("Prose.</p>"));
        let literal_pipes = format!("no table |||||||||||||||| {}\n", "\nline".repeat(4200));
        let fenced_pipes = format!("```\n{literal_pipes}```");
        assert_eq!(
            convert_historical_markdown(&fenced_pipes, links).unwrap().html,
            format!("<pre><code>{literal_pipes}</code></pre>"),
        );
        let large_valid_source = format!("~~~text\n{}~~~", "Objectif synthétique.\n".repeat(1000));
        assert!(convert_historical_markdown(&large_valid_source, links).is_ok());
    }
}

#[test]
fn unused_reference_definitions_do_not_count_towards_the_html_byte_limit() {
    let definition = format!("[unused]: https://example.test/{}\n", "a".repeat(800));
    let archived = format!("{}\nKept body.", definition.repeat(2600));
    assert!(archived.len() > MAX_RICH_TEXT_HTML_BYTES);
    for links in [HistoricalLinkPolicy::RepairLegacyLinkLabels, HistoricalLinkPolicy::Strict] {
        assert_eq!(convert_historical_markdown(&archived, links).unwrap().html, "<p>Kept body.</p>");
    }
}

#[test]
fn plain_text_preserves_historical_pre_and_post_sanitizer_limits() {
    let convert = |source: &str| convert_to_html(source, Format::PlainText, Profile::RichText, true);
    for (character, cost) in [('"', 6), ('\'', 6), ('\u{a0}', 6), ('&', 5), ('<', 4), ('>', 4)] {
        let maximum = (MAX_RICH_TEXT_HTML_BYTES - 10) / cost;
        let exact = format!("{}End", character.to_string().repeat(maximum));
        assert!(convert(&exact).is_ok(), "an objective at the limit was rejected: {character:?}");
        let too_large = format!("{character}{exact}");
        let Err(error) = convert(&too_large) else { panic!("missed the byte cap: {character:?}") };
        assert_eq!(error.to_string(), "Serialized HTML exceeds its byte limit.");
    }
    let exact = "a".repeat(500_000);
    assert!(convert(&exact).is_ok());
    let too_large = format!("{exact}a");
    let Err(error) = convert(&too_large) else { panic!("missed the visible character cap") };
    assert_eq!(error.to_string(), "Visible text exceeds its character limit.");
    let exact = format!("End{}", "\n".repeat(49_999));
    assert!(convert(&exact).is_ok());
    let too_many = format!("{exact}\n");
    let Err(error) = convert(&too_many) else { panic!("missed the paragraph cap") };
    assert_eq!(error.to_string(), "Editorial structure exceeds its limit.");
}

#[test]
fn unknown_embedded_document_reference_policy_is_not_silently_removed() {
    let source = r#"<p><a href="galaris://agent/7" data-resource-card="not a card">Title</a></p>"#;
    assert!(matches!(normalize_html(source, Profile::Document, true), Err(Error::Unsupported(_))));
}

#[test]
fn stored_document_text_projects_links_without_refreshing_or_rendering_cards() {
    let href = "galaris://agent/7";
    let source = r##"<p><a href="galaris://agent/7" data-resource-mode="link" data-resource-card="&lt;blockquote class=&quot;galaris-link-card&quot;&gt;&lt;p&gt;Card metadata&lt;/p&gt;&lt;/blockquote&gt;" data-resource-size="640x360">Visible title</a></p>"##;
    assert_eq!(visible_stored_document_text(source, false).unwrap(), "Visible title");
    assert_eq!(visible_stored_document_text(source, true).unwrap(), format!("Visible title ({href})"));
    assert!(matches!(normalize_html(source, Profile::Document, true), Err(Error::Unsupported(_))));
    assert!(visible_stored_document_text(&source.replace("</a>", "</em>"), false).is_err());
}

#[test]
fn stored_document_text_preserves_a_legacy_noncharacter_only_as_text() {
    let source = "<p>First\u{fffe}second</p>";
    assert_eq!(visible_stored_document_text(source, false).unwrap(), "First\u{fffe}second");
    assert!(matches!(normalize_html(source, Profile::Document, true), Err(Error::Unsupported(_))));
    assert!(visible_stored_document_text("<p title=\"\u{fffe}\">Text</p>", false).is_err());
}

#[test]
fn validated_opaque_reference_cannot_consume_existing_browser_reference() {
    let source = r#"<p><a href="https://galaris.invalid/editorial-reference/0">browser</a><a href="galaris://agent/7">opaque</a></p>"#;
    assert_eq!(normalize_html(source, Profile::RichText, true).unwrap(), source);
}

#[test]
fn malformed_token_is_not_silently_repaired_by_html5ever() {
    let source = "<p>Exemple</p attr>";
    assert!(matches!(normalize_html(source, Profile::RichText, true), Err(Error::Unsupported(_))));
}
