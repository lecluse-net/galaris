use crate::core::editorial::editorial_html;

/// Only model-produced text gets HTML5 repair. Never copy attributes or
/// active content into a Work objective. Resource references are inert.
pub(in crate::app::orchestration::work) fn generated_objective(value: &str) -> Option<String> {
    let value = value.trim();
    if let Some(html) = super::editorial_html(value) {
        return Some(html);
    }
    if value.contains('\0') {
        return None;
    }
    let document = scraper::Html::parse_fragment(value);
    let mut stack = vec![(document.tree.root(), false)];
    let mut text = String::new();
    while let Some((node, closing)) = stack.pop() {
        if closing {
            text.push('\n');
            continue;
        }
        match node.value() {
            scraper::Node::Text(content) => text.push_str(&content.text),
            scraper::Node::Element(element) => {
                if let Some(locator) = match element.name() {
                    "img" => element.attr("src"),
                    "a" => element.attr("href"),
                    _ => None,
                } {
                    text.push_str(locator);
                    text.push(' ');
                }
                match element.name() {
                    "script" | "style" | "template" | "iframe" | "noscript" => continue,
                    "br" | "hr" => text.push('\n'),
                    "p" | "div" | "li" | "blockquote" | "pre" | "td" | "th" | "h1" | "h2"
                    | "h3" | "h4" | "h5" | "h6" => {
                        text.push('\n');
                        stack.push((node, true));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        stack.extend(node.children().rev().map(|child| (child, false)));
    }
    let escaped = text
        .trim()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    editorial_html(&escaped.replace('\n', "<br>"))
}
