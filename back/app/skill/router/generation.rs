use super::storage;

pub(crate) fn service_skill_target(id: i32, code: &str) -> String {
    format!("galaris://skill/{}/SKILL.md", skill_code(id, code))
}

pub(crate) fn skill_code(id: i32, code: &str) -> String {
    if code.len() <= 92 && storage::valid_code(code) {
        return format!("service-{code}");
    }
    let lower = code.to_lowercase();
    let slug = lower
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let suffix = format!("-{id}");
    let mut prefix = format!("service-{}", if slug.is_empty() { "api" } else { &slug });
    prefix.truncate(100 - suffix.len());
    format!("{}{suffix}", prefix.trim_end_matches('-'))
}
