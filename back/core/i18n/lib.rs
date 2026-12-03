//! Language resolution and module-owned backend messages.
//!
//! Frontend locales are a separate Vite asset. Rust HTTP and worker callers
//! supply the committed user preference and instance default they have loaded.

use serde_json::Value;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    French,
    Chinese,
}

impl Language {
    pub const ALL: [Self; 3] = [Self::English, Self::French, Self::Chinese];

    pub fn from_code(value: &str) -> Option<Self> {
        match value {
            "en" => Some(Self::English),
            "fr" => Some(Self::French),
            "zh" => Some(Self::Chinese),
            _ => None,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::French => "fr",
            Self::Chinese => "zh",
        }
    }
}

/// An unset or unrecognized instance preference falls back to English.
pub fn default_language(value: Option<&str>) -> Language {
    value.and_then(Language::from_code).unwrap_or_default()
}

fn locale(value: &str) -> Option<Language> {
    let base = value
        .trim_matches(legacy_whitespace)
        .split('-')
        .next()?;
    Language::ALL
        .into_iter()
        .find(|lang| lang.code().eq_ignore_ascii_case(base))
}

fn legacy_whitespace(character: char) -> bool {
    // Python str.strip also recognizes ASCII information separators.
    character.is_whitespace() || matches!(character, '\u{1c}'..='\u{1f}')
}

/// A valid user preference wins over a source locale and the instance default.
pub fn resolve_language(
    user_preference: Option<&str>,
    source_locale: Option<&str>,
    instance_default: Language,
) -> Language {
    user_preference
        .and_then(locale)
        .or_else(|| source_locale.and_then(locale))
        .unwrap_or(instance_default)
}

fn catalog() -> &'static Value {
    static MESSAGES: OnceLock<Value> = OnceLock::new();
    MESSAGES.get_or_init(|| {
        serde_json::from_slice(include_bytes!("native_catalog.json"))
            .expect("generated backend translation catalog is invalid")
    })
}

fn lookup(language: Language, key: &str) -> Option<&'static str> {
    let node = key
        .split('.')
        .try_fold(catalog().get(language.code())?, |node, part| node.get(part))?;
    node.as_str()
}

/// Return an untouched message template, then fall back to the instance
/// language and finally to the key. Explicit language and instance default are
/// independent so partially translated catalogs preserve the same behavior.
pub fn t(key: &str, language: Language, instance_default: Language) -> &str {
    if let Some(message) = lookup(language, key) {
        return message;
    }
    if language != instance_default {
        return lookup(instance_default, key).unwrap_or(key);
    }
    key
}

/// Render named placeholders after omitting empty tagged sections.
///
/// The caller formats typed values at the boundary. None is the Python
/// renderer's null value, distinct from an absent key.
pub fn render_prompt(
    template: &str,
    optional_sections: &[(&str, &str)],
    values: &[(&str, Option<&str>)],
) -> String {
    let value_for = |name| values.iter().rev().find(|(key, _)| *key == name).map(|(_, value)| *value);
    let mut template = std::borrow::Cow::Borrowed(template);
    for (name, tag) in optional_sections {
        let value = value_for(*name).flatten().unwrap_or("");
        if value.trim_matches(legacy_whitespace).is_empty() {
            template = std::borrow::Cow::Owned(without_section(&template, tag));
        }
    }

    let mut rendered = String::new();
    let mut remaining = template.as_ref();
    while let Some((before, after_open)) = remaining.split_once("${") {
        rendered.push_str(before);
        if let Some((name, rest)) = placeholder(after_open) {
            match value_for(name) {
                Some(value) => rendered.push_str(value.unwrap_or("")),
                None => {
                    rendered.push_str("${");
                    rendered.push_str(name);
                    rendered.push('}');
                }
            }
            remaining = rest;
        } else {
            rendered.push_str("${");
            remaining = after_open;
        }
    }
    rendered.push_str(remaining);
    rendered.trim_matches(legacy_whitespace).to_owned()
}

fn placeholder(value: &str) -> Option<(&str, &str)> {
    let mut bytes = value.bytes();
    let first = bytes.next()?;
    if !first.is_ascii_alphabetic() && first != b'_' {
        return None;
    }
    let length = 1 + bytes.take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_').count();
    (value.as_bytes().get(length) == Some(&b'}')).then(|| (&value[..length], &value[length + 1..]))
}

fn without_section(template: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut output = String::new();
    let mut remaining = template;
    while let Some((before, body)) = remaining.split_once(&open) {
        let Some((_, rest)) = body.split_once(&close) else {
            break;
        };
        output.push_str(before.strip_suffix('\n').unwrap_or(before));
        remaining = rest;
    }
    output.push_str(remaining);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_precedence_matches_user_and_background_callers() {
        assert_eq!(default_language(None), Language::English);
        assert_eq!(default_language(Some("FR")), Language::English);
        let instance = default_language(Some("fr"));
        assert_eq!(resolve_language(Some(" ZH-cn "), Some("en"), instance), Language::Chinese);
        assert_eq!(resolve_language(Some("de"), Some("EN-us"), instance), Language::English);
        assert_eq!(resolve_language(None, Some("de"), instance), Language::French);
    }

    #[test]
    fn message_lookup_retains_templates_and_the_configured_fallback() {
        assert_eq!(catalog().as_object().unwrap().len(), Language::ALL.len());
        assert!(Language::ALL.iter().all(|language| catalog().get(language.code()).is_some()));
        let key = "prompts.planner_notice";
        assert!(t(key, Language::English, Language::French).contains("{steps}"));
        assert_eq!(t(key, Language::Chinese, Language::French), t(key, Language::French, Language::English));
        assert_eq!(t(key, Language::Chinese, Language::Chinese), key);
        assert_eq!(t("user_api.errors.user_not_found", Language::Chinese, Language::English), "未找到用户");
        assert_eq!(
            t("authorize_api.errors.not_authenticated", Language::French, Language::English),
            "Authentification requise"
        );
        assert_eq!(t("prompts", Language::English, Language::French), "prompts");
    }

    #[test]
    fn prompt_preserves_other_braces_and_unknown_placeholders() {
        assert_eq!(
            render_prompt(
                " Agent=${agent}; JSON={\"price\": \"$5\"}; ${unknown} | null=${nil} ",
                &[],
                &[("agent", Some("Ada")), ("nil", None)]
            ),
            "Agent=Ada; JSON={\"price\": \"$5\"}; ${unknown} | null="
        );
        assert_eq!(render_prompt("${${nested}}", &[], &[("nested", Some("yes"))]), "${yes}");
    }

    #[test]
    fn optional_prompt_sections_do_not_remove_surrounding_context() {
        let sections = [("context", "plan-shared-context")];
        let prompt = "Before\n<plan-shared-context>\n${context}\n</plan-shared-context>\nAfter";
        assert_eq!(render_prompt(prompt, &sections, &[("context", Some(" "))]), "Before\nAfter");
        assert_eq!(
            render_prompt(prompt, &sections, &[("context", Some("Previous result"))]),
            "Before\n<plan-shared-context>\nPrevious result\n</plan-shared-context>\nAfter"
        );
    }
}
