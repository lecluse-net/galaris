pub(crate) use galaris_app_image::geometry::*;

/// An explicit publisher scopes the rules. A bare alias must match exactly
/// one author, independent of registration order.
pub(crate) fn resolve(author: Option<&str>, name: &str, requested: Pixels) -> Option<Selection> {
    let mut matches = super::native::adapters().sizes
        .iter()
        .filter(|entry| author.is_none_or(|id| entry.author.eq_ignore_ascii_case(id)))
        .filter_map(|entry| (entry.select)(name, requested));
    let selected = matches.next()?;
    matches.next().is_none().then_some(selected)
}

#[cfg(test)]
#[path = "tests/dimensions/mod.rs"]
mod tests;
