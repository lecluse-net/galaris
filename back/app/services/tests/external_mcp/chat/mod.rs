use super::*;
const URI: &str = "ui://garden/calendar";

#[test]
fn chat_mcp_app_requires_one_visible_read_tool_with_a_matching_live_contract() {
    let tool = json!({
        "name":"calendar",
        "annotations":{"readOnlyHint":true},
        "_meta":{"ui":{"resourceUri":URI}},
        "inputSchema":{"type":"object","properties":{"month":{"type":"integer"}}}
    });
    let args = json!({"month":5});
    let check = |tools: &[Value]| validate(tools, "calendar", URI, Some(&args)).is_ok();
    assert!(check(std::slice::from_ref(&tool)));
    assert!(!check(&[tool.clone(), tool.clone()]));
    let mut local = tool.clone();
    local["inputSchema"] = json!({
        "description":"x".repeat(32_769),
        "$defs":{"month":{"type":"integer"}},
        "properties":{"month":{"$ref":"#/$defs/month"},"code":{"type":"string","pattern":"^[a-z]+$"}}
    });
    assert!(check(&[local]));
    assert!(
        validate(
            std::slice::from_ref(&tool),
            "calendar",
            URI,
            Some(&json!({"month":"May"}))
        )
        .is_err()
    );
    for (path, replacement) in [
        ("/annotations/readOnlyHint", json!(false)),
        ("/_meta/ui/resourceUri", json!("ui://garden/catalog")),
        (
            "/_meta/ui",
            json!({"resourceUri":URI,"visibility":["model"]}),
        ),
        ("/inputSchema", json!({"$ref":"urn:unsupported"})),
    ] {
        let mut changed = tool.clone();
        *changed.pointer_mut(path).unwrap() = replacement;
        assert!(!check(&[changed]));
    }
}

#[test]
fn chat_mcp_app_reads_one_exact_html_document_without_a_byte_quota() {
    let item = json!({"uri":URI,"mimeType":MIME,"text":"é".repeat(128_000)});
    assert!(document(&json!({"contents":[item]}), URI).is_some());
    assert!(document(&json!({"contents":[item,item]}), URI).is_none());
    assert!(document(&json!({"contents":[item]}), "ui://garden/other").is_none());
    let mut large = item;
    large["text"] = json!("é".repeat(128_001));
    assert_eq!(
        document(&json!({"contents":[large]}), URI).unwrap()["html"],
        large["text"]
    );
}
