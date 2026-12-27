use std::borrow::Cow;

/// Only standalone tags in configured text are evaluated. Never parse caller data.
pub(crate) fn render<'a>(
    source: &'a str,
    stage: &str,
    services: &[String],
) -> Cow<'a, str> {
    if !source.contains("{{#if") {
        return Cow::Borrowed(source);
    }

    // Pair complete directives first. Keep unmatched delimiters, examples
    // and unfamiliar template syntax as ordinary user text.
    let mut stack = Vec::new();
    let mut pairs = std::collections::HashMap::new();
    for (index, line) in source.split_inclusive('\n').enumerate() {
        let tag = line.trim();
        if tag == "{{/if}}" {
            if let Some((start, Some(include))) = stack.pop() {
                pairs.insert(start, (index, include));
            }
        } else if let Some(value) = tag
            .strip_prefix("{{#if ")
            .and_then(|s| s.strip_suffix("}}"))
        {
            let include = value.split_once(':').and_then(|(kind, name)| {
                if name.is_empty()
                    || name.contains(['{', '}'])
                    || name.contains(char::is_whitespace)
                {
                    return None;
                }
                match kind {
                    "stage" => Some(name == stage),
                    "service" => Some(services.iter().any(|code| code == name)),
                    _ => None,
                }
            });
            stack.push((index, include));
        }
    }
    if pairs.is_empty() {
        return Cow::Borrowed(source);
    }
    let mut output = String::new();
    let mut ends = Vec::new();
    let mut skip_to = None;
    for (index, line) in source.split_inclusive('\n').enumerate() {
        if skip_to.is_some_and(|end| index <= end) {
            continue;
        }
        if ends.last() == Some(&index) {
            ends.pop();
        } else if let Some(&(end, include)) = pairs.get(&index) {
            if include {
                ends.push(end);
            } else {
                skip_to = Some(end);
            }
        } else {
            output.push_str(line);
        }
    }
    Cow::Owned(output)
}

#[test]
fn conditional_prompt_evaluates_only_matching_blocks_and_preserves_literal_text() {
    let source = "A\n{{#if stage:chat}}\nB\n{{#if service:calendar}}\nC\n{{/if}}\n{{/if}}\nD";
    let active = ["calendar".to_owned()];
    assert_eq!(render(source, "chat", &active), "A\nB\nC\nD");
    assert_eq!(render(source, "chat", &[]), "A\nB\nD");
    assert_eq!(render(source, "work", &active), "A\nD");
    for literal in [
        "Inline {{#if tag}} word",
        "{{/if}}",
        "{{#if service:calendar}}",
        "{{#if unknown:case}}\n{{/if}}",
    ] {
        assert_eq!(render(literal, "chat", &[]), literal);
    }
}
