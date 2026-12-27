mod credentials;
pub(crate) mod fragment;
mod paragraph;

pub(crate) use credentials::{redact_secrets, safe_text};
pub(crate) use paragraph::{editorial_html, paragraph};

/// Preserve the paragraph representation used on retries. Rich text may
/// describe a resource, but it never authorizes a read or a write.
pub(crate) fn text_instruction(value: &str) -> Option<(String, String)> {
    if let Some(content) = paragraph(value) {
        return Some((content.html, content.visible));
    }
    let html = if value.to_ascii_lowercase().contains("<img") {
        fragment::parse_instruction(value).ok()?.serialize_source()
    } else {
        value.to_owned()
    };
    let html = fragment::normalize_fragment(&html, fragment::Profile::RichText).ok()?;
    let visible = instruction_text(&html)?;
    Some((html, visible))
}

pub(crate) fn instruction_text(html: &str) -> Option<String> {
    let mut fragment = fragment::parse_instruction(html).ok()?;
    fragment.project_links();
    let text = fragment.visible_text().ok()?;
    (!text.is_empty() && !text.contains('\0')).then_some(text)
}
