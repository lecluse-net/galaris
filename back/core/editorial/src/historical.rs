//! Compatibility checks for persisted Markdown written by the historical
//! Python renderer. Live editorial consumers keep the existing public API.

use std::sync::LazyLock;

use crate::{
    Error, Format, LEGACY_LINK_WARNING, LegacyConversion, Profile,
    canonicalize_tree, check_size, convert_to_html, markdown_parser, policy, tree,
};
use crate::historical_links::{Anchor, HistoricalFormatter, anchor};

#[path = "historical_nesting.rs"]
mod nesting;
#[path = "historical_tables.rs"]
mod tables;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HistoricalLinkPolicy {
    RepairLegacyLinkLabels,
    Strict,
}

// The historical block parser stops tokenizing a nested range at this level.
const HISTORICAL_NESTING_LIMIT: u32 = 20;

/// Render historical rich text when the portable parser makes the same
/// editorial decisions. A caller must keep the original format if this
/// returns an error. This pathway never widens the RichText tag or URI policy.
pub fn convert_historical_markdown(source: &str, links: HistoricalLinkPolicy) -> Result<LegacyConversion, Error> {
    let converted = convert_historical_markdown_once(source, links)?;
    // The historical Task attribute validates the converted HTML a second time.
    let validate = |html: &str| validate(html, Profile::RichText);
    let html = canonicalize_tree(validate(&converted.html)?, Profile::RichText, true, validate)?;
    Ok(LegacyConversion { html, ..converted })
}

/// One historical normalization, for migrations persisting the result directly.
pub fn convert_historical_markdown_once(source: &str, links: HistoricalLinkPolicy) -> Result<LegacyConversion, Error> {
    render_markdown_once(source, Profile::RichText, links)
}

/// Historical Memory and Document storage publishes one sanitized fragment.
/// The immutable original is retained by the caller, including repaired links.
pub fn convert_historical_fragment(source: &str, format: Format, profile: Profile) -> Result<LegacyConversion, Error> {
    let html = match format {
        Format::Markdown => return render_markdown_once(source, profile, HistoricalLinkPolicy::RepairLegacyLinkLabels),
        Format::PlainText if profile == Profile::RichText => convert_to_html(source, format, profile, true)?,
        Format::PlainText => {
            let mut html = String::new();
            for line in source.split('\n') {
                html.push_str("<p>");
                tree::escaped(&mut html, line, false);
                html.push_str("</p>");
            }
            normalize_historical(&html, profile)?
        }
        Format::Html => normalize_historical(source, profile)?,
    };
    Ok(LegacyConversion { html, warnings: Vec::new() })
}

fn normalize_historical(source: &str, profile: Profile) -> Result<String, Error> {
    canonicalize_tree(validate(source, profile)?, profile, true, |html| validate(html, profile))
}

fn render_markdown_once(source: &str, profile: Profile, links: HistoricalLinkPolicy) -> Result<LegacyConversion, Error> {
    static PARSER: LazyLock<markdown_it::MarkdownIt> = LazyLock::new(|| {
        let mut parser = markdown_parser();
        parser.max_nesting = HISTORICAL_NESTING_LIMIT;
        nesting::configure(&mut parser);
        tables::configure(&mut parser);
        parser.link_formatter = Box::new(HistoricalFormatter);
        parser
    });
    // The historical cap applies to rendered HTML, not raw Markdown. For
    // instance unused link definitions can make the source much larger.
    let rendered = PARSER.parse(source).render();
    check_size(&rendered, profile, true)?;
    // Keep unsanitized *syntax* just until the exact historical link decision
    // is made. A validated tree is still required before anything is returned.
    let mut root = tree::parse_historical_markdown(&rendered, profile, true)?;
    let downgraded = normalize_anchors(&mut root, links)?;
    let html = canonicalize_tree(root, profile, true, |html| validate(html, profile))?;
    Ok(LegacyConversion { html, warnings: vec![LEGACY_LINK_WARNING; downgraded] })
}

fn validate(html: &str, profile: Profile) -> Result<tree::Node, Error> {
    check_size(html, profile, true)?;
    tree::parse_historical_markdown(html, profile, false)
}

fn normalize_anchors(root: &mut tree::Node, links: HistoricalLinkPolicy) -> Result<usize, Error> {
    let mut warnings = 0;
    let mut failure = None;
    root.walk_mut(&mut |node| {
        if failure.is_some() || node.tag != "a" {
            return;
        }
        let Some(href) = node.attr("href") else { return };
        match anchor(href) {
            Anchor::Keep => (),
            Anchor::RemoveHref => {
                // The old HTML sanitizer preserved this label as an anchor
                // without a target, not as the repaired legacy span.
                node.attrs.remove("href");
            }
            Anchor::Invalid if links == HistoricalLinkPolicy::RepairLegacyLinkLabels => {
                node.tag = "span".into();
                node.attrs.clear();
                warnings += 1;
            }
            Anchor::Invalid => failure = Some(Error::invalid(policy::LINK_ERROR)),
            Anchor::NeedsLegacy => failure = Some(Error::unsupported(
                "Historical Markdown link normalization requires the original renderer.",
            )),
        }
    });
    failure.map_or(Ok(warnings), Err)
}
