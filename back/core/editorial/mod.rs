mod credentials;
pub(crate) mod fragment;
mod paragraph;

pub(crate) use credentials::{redact_secrets, safe_text};
pub(crate) use paragraph::{editorial_html, paragraph};

/// User-authored instructions for text-only execution. Keep the existing
/// paragraph representation for retries and reject resources before cleanup.
pub(crate) fn text_instruction(value: &str) -> Option<(String, String)> {
    if let Some(content) = paragraph(value) {
        return Some((content.html, content.visible));
    }
    if value.chars().count() > 100_000 || !value.trim_start().starts_with('<') {
        return None;
    }
    instruction_text(value)?;
    let html = fragment::normalize_fragment(value, fragment::Profile::RichText, true).ok()?;
    let visible = instruction_text(&html)?;
    Some((html, visible))
}

/// Text-only execution cannot grant access to embedded resources. Inspect
/// decoded text as well as attributes so inline formatting cannot hide a URI.
pub(crate) fn instruction_text(html: &str) -> Option<String> {
    use self::fragment::{Profile, parse_fragment};
    let fragment = parse_fragment(html, Profile::RichText, true).ok()?;
    if fragment.has_resource_markup() {
        return None;
    }
    let text = fragment.visible_text().ok()?;
    (!text.is_empty()
        && text.chars().count() <= 100_000
        && !text.contains("://")
        && !text.contains("![")
        && !text.contains('\0'))
    .then_some(text)
}
