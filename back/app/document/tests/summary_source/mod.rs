use super::*;

#[test]
fn keeps_text_at_any_depth_without_recursive_calls() {
    let html = format!(
        "{}<ol start='3'><li> keep </li></ol>{}",
        "<div>".repeat(100),
        "</div>".repeat(100)
    );
    assert_eq!(editorial_text(&html).unwrap(), "3. keep");
}

#[test]
fn document_projection_ignores_scripts_styles_and_link_targets() {
    let body = concat!("<h1>R&eacute;sumé</h1><p>Deux&nbsp; <a href=\"https://example.test\">axes</a></p>",
        "<ol start=\"3\"><li>Premier</li><li>Second</li></ol><figure><img alt=\"Mesure\"></figure>",
        "<style>.preview {color:red}</style><script>hiddenFragment()</script>");
    assert_eq!(collapse(&editorial_text(body).unwrap()), "Résumé Deux axes 3. Premier 4. Second Mesure");
}

#[test]
fn json_projection_keeps_unicode_exact_integers_and_ordinary_object_keys() {
    let raw = r#" { "z": 1E-7, "\u00e9": [9999999999999999999999999, -0, -0.0], "a": {"$serde_json::private::Number":"3"} } "#;
    assert_eq!(canonical_data(raw).unwrap(), r#"{"a":{"$serde_json::private::Number":"3"},"z":1e-07,"é":[9999999999999999999999999,0,-0.0]}"#);
    assert_eq!(canonical_data(" [ true, null ] ").unwrap(), "[true,null]");
    assert_eq!(canonical_data("1e9999").unwrap(), "1e9999");
    assert!(canonical_data("1e").is_err());
}
