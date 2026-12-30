mod credentials;
pub mod fragment;
mod paragraph;

pub use credentials::{redact_secrets, safe_text};
pub use paragraph::{editorial_html, paragraph};

/// Preserve the paragraph representation used on retries. Rich text may
/// describe a resource, but it never authorizes a read or a write.
pub fn text_instruction(value: &str) -> Option<(String, String)> {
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

pub fn instruction_text(html: &str) -> Option<String> {
    let mut fragment = fragment::parse_instruction(html).ok()?;
    fragment.project_links();
    let text = fragment.visible_text().ok()?;
    (!text.is_empty() && !text.contains('\0')).then_some(text)
}

// Unicode decimal digits form ordered runs of ten, including adjacent math styles.
pub fn decimal_digit(ch: char) -> Option<u32> {
    use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
    if let Some(value) = ch.to_digit(10) {
        return Some(value);
    }
    if ch.general_category() != GeneralCategory::DecimalNumber {
        return None;
    }
    let end = u32::from(ch);
    let mut start = end;
    while char::from_u32(start - 1)
        .is_some_and(|ch| ch.general_category() == GeneralCategory::DecimalNumber)
    {
        start -= 1;
    }
    Some((end - start) % 10)
}
