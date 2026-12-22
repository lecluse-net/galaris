use std::borrow::Cow;

/// Only standalone tags in configured text are evaluated. Never parse caller data.
pub(crate) fn render<'a>(
    source: &'a str,
    stage: &str,
    services: &[String],
) -> Result<Cow<'a, str>, &'static str> {
    if !source.contains("{{#if") && !source.contains("{{/if") {
        return Ok(Cow::Borrowed(source));
    }
    let mut output = String::new();
    let mut parents = Vec::new();
    let mut visible = true;
    for line in source.split_inclusive('\n') {
        let tag = line.trim();
        if tag == "{{/if}}" {
            visible = parents.pop().ok_or("Unexpected closing prompt tag")?;
        } else if tag.starts_with("{{#if") {
            let (kind, value) = tag.strip_prefix("{{#if ")
                .and_then(|s| s.strip_suffix("}}"))
                .and_then(|s| s.split_once(':'))
                .filter(|(_, s)| !s.is_empty() && !s.contains(['{', '}']) && !s.contains(char::is_whitespace))
                .ok_or("Invalid prompt condition. Expected {{#if service:code}} or {{#if stage:name}}")?;
            parents.push(visible);
            visible &= match kind {
                "stage" => value == stage,
                "service" => services.iter().any(|code| code == value),
                _ => return Err("Unknown prompt condition"),
            };
        } else if tag.contains("{{#if") || tag.contains("{{/if") {
            return Err("Prompt tags must be on separate lines");
        } else if visible {
            output.push_str(line);
        }
    }
    if !parents.is_empty() {
        return Err("Missing {{/if}} in prompt");
    }
    Ok(Cow::Owned(output))
}

#[test]
fn conditional_prompt_keeps_only_matching_blocks_and_rejects_unbalanced_tags() {
    let source = "A\n{{#if stage:chat}}\nB\n{{#if service:calendar}}\nC\n{{/if}}\n{{/if}}\nD";
    let active = ["calendar".to_owned()];
    assert_eq!(render(source, "chat", &active).unwrap(), "A\nB\nC\nD");
    assert_eq!(render(source, "chat", &[]).unwrap(), "A\nB\nD");
    assert_eq!(render(source, "work", &active).unwrap(), "A\nD");
    for invalid in ["{{/if}}", "{{#if service:calendar}}", "{{#if unknown:case}}\n{{/if}}"] {
        assert!(render(invalid, "chat", &[]).is_err());
    }
}
