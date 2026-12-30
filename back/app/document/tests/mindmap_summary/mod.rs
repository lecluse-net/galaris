use super::*;

#[test]
fn projection_keeps_branch_order_and_only_visible_rich_content() {
    let map = r#"{"version":1,"nodes":[
        {"id":"child","parent":"root","title":"Child","body_html":"<p>Evidence</p><script>hiddenFragment()</script>"},
        {"id":"root","parent":null,"title":"Root","link":"https://example.test/"},
        {"id":"sibling","parent":"root","title":"Sibling","value":"42"}
    ],"connectors":[{"source":"child","target":"sibling","label":"Measured"}]}"#;
    assert_eq!(extract(map), Ok("Root\nChild\nEvidence\nSibling\n42\nMeasured".into()));
    assert!(extract(&map.replace("\"parent\":null", "\"parent\":\"sibling\"")).is_err());
}
