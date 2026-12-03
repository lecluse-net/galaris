//! Versioned editorial fragment processing. Document source is not safe to
//! render directly; its existing host still owns the sandbox and reader ACL.
//!
//! This crate has no runtime consumers until the host qualifies its inputs.

mod policy;
mod tree;
mod uri;
mod historical;
mod historical_links;
mod casefold;
mod lexical_key;

pub use casefold::casefold;
pub use lexical_key::latin_mark_folded_words;
pub use historical::{HistoricalLinkPolicy, convert_historical_fragment, convert_historical_markdown, convert_historical_markdown_once};

use std::{collections::{HashMap, HashSet}, fmt, sync::LazyLock};
use tree::{Child, Node};

pub const PROFILE_VERSION: u32 = 1;
pub const EXTRACTOR_VERSION: u32 = 1;
/// Bound on the serialized rich-text fragment, including literal text escapes.
pub const MAX_RICH_TEXT_HTML_BYTES: usize = 2_000_000;
const MAX_TEXT_CHARS: usize = 500_000;
const LEGACY_LINK_WARNING: &str =
    "Invalid link retained as text; original destination preserved in the source revision.";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    RichText,
    /// Retains interactive source. Rendering requires a separate sandbox.
    Document,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(String),
    /// The caller must not store a rendered substitute for this source.
    Unsupported(String),
}

impl Error {
    pub(crate) fn invalid(message: impl Into<String>) -> Self { Self::Invalid(message.into()) }
    pub(crate) fn unsupported(message: impl Into<String>) -> Self { Self::Unsupported(message.into()) }
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self { Self::Invalid(message) | Self::Unsupported(message) => out.write_str(message) }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format { Html, PlainText, Markdown }

#[derive(Debug, PartialEq, Eq)]
pub struct LegacyConversion {
    pub html: String,
    /// The caller retains the untouched original in its existing revision.
    pub warnings: Vec<&'static str>,
}

fn interactive(node: &Node) -> bool {
    policy::has(policy::DOCUMENT_TAGS, &node.tag)
        || node.attrs.keys().any(|key| key == "id" || key.starts_with("on") || key.starts_with("data-dataset"))
        || node.attr("class").is_some_and(|class| !policy::code_class(&node.tag, class) && !policy::editorial_classes(class))
        || node.attr("style").is_some_and(|style| policy::style(style).is_err())
}

fn builder(profile: Profile) -> ammonia::Builder<'static> {
    let mut tags: HashSet<_> = policy::TAGS.split_ascii_whitespace().collect();
    let mut attrs: HashMap<_, HashSet<_>> = policy::ATTRIBUTES.iter()
        .map(|&(tag, attributes)| (tag, attributes.split_ascii_whitespace().collect())).collect();
    let mut generic: HashSet<_> = ["style", "class"].into();
    if profile == Profile::Document {
        tags.insert("script");
        attrs.insert("figure", ["data-galaris-chart"].into());
        attrs.insert("script", ["src", "type", "async", "defer"].into());
        generic.extend(policy::REFERENCE_ATTRIBUTES.split_ascii_whitespace());
    } else {
        tags.remove("img");
    }
    let mut builder = ammonia::Builder::default();
    builder.tags(tags).tag_attributes(attrs).generic_attributes(generic)
        .link_rel(None).strip_comments(true)
        .clean_content_tags(if profile == Profile::Document { HashSet::new() } else { ["script", "style"].into() })
        .url_schemes(["http", "https", "mailto", "document"].into())
        .filter_style_properties(policy::STYLES.split_ascii_whitespace().collect());
    builder
}

fn check_size(html: &str, profile: Profile, limit_length: bool) -> Result<(), Error> {
    if limit_length && profile == Profile::RichText && html.len() > MAX_RICH_TEXT_HTML_BYTES {
        return Err(Error::invalid("Serialized HTML exceeds its byte limit."));
    }
    Ok(())
}

fn parse(html: &str, profile: Profile, limit_length: bool) -> Result<Node, Error> {
    check_size(html, profile, limit_length)?;
    tree::parse(html, profile, false)
}

fn canonicalize(root: Node, profile: Profile, limit_length: bool) -> Result<String, Error> {
    canonicalize_tree(root, profile, limit_length, |html| parse(html, profile, limit_length))
}

fn canonicalize_tree(
    mut root: Node, profile: Profile, limit_length: bool, reparse: impl FnOnce(&str) -> Result<Node, Error>,
) -> Result<String, Error> {
    if profile == Profile::Document && root.any(&interactive) {
        return Ok(root.html());
    }
    root.compact();
    let structure = root.children.iter().any(|child| {
        matches!(child, Child::Element(node) if policy::has("hr table figure", &node.tag))
    });

    // Protect only URI spellings already validated by the strict parser.
    // Reserve markers against decoded anchor values, not against raw text:
    // the sanitizer can change entity spelling, and only anchors are restored.
    // The single advancing counter bounds marker searches even for collisions.
    let mut existing = HashSet::new();
    root.walk_mut(&mut |node| {
        if node.tag == "a" && let Some(href) = node.attr("href") {
            existing.insert(href.to_owned());
        }
    });
    let mut references = HashMap::new();
    let mut counter = 0;
    root.walk_mut(&mut |node| {
        if node.tag == "a"
            && let Some(href) = node.attrs.get_mut("href")
            && (uri::link(href) == Some(uri::Link::Opaque) || profile == Profile::Document && href.starts_with('#'))
        {
            let marker = loop {
                let marker = format!("https://galaris.invalid/editorial-reference/{counter}");
                counter += 1;
                if !existing.contains(&marker) {
                    break marker;
                }
            };
            references.insert(marker.clone(), std::mem::replace(href, marker));
        }
    });
    let sanitized = builder(profile).clean(&root.html()).to_string();
    let mut clean = reparse(&sanitized)?;
    clean.walk_mut(&mut |node| {
        if node.tag == "a"
            && let Some(href) = node.attrs.get_mut("href")
            && let Some(original) = references.remove(href)
        {
            *href = original;
        }
    });
    if !references.is_empty() {
        return Err(Error::unsupported("A validated resource reference was lost during HTML sanitation."));
    }
    let visible = clean.visible(false);
    if limit_length && profile == Profile::RichText && visible.chars().count() > MAX_TEXT_CHARS {
        return Err(Error::invalid("Visible text exceeds its character limit."));
    }
    if visible.is_empty() && !structure && !clean.any(&|node| node.tag == "img") {
        return Ok(String::new());
    }
    Ok(clean.html())
}

pub fn normalize_html(html: &str, profile: Profile, limit_length: bool) -> Result<String, Error> {
    canonicalize(parse(html, profile, limit_length)?, profile, limit_length)
}

/// Render the top-level blocks with the File Share Document representation.
pub fn file_html_blocks(source: &str) -> Result<impl Iterator<Item = String>, Error> {
    let root = parse(source, Profile::Document, false)?;
    Ok(root.children.into_iter().filter_map(|child| {
        Some(match child {
            Child::Element(block) => block.html(),
            Child::Text(text) if text.trim_matches(tree::space).is_empty() => return None,
            Child::Text(text) => {
                let mut block = String::from("<p>");
                tree::escaped(&mut block, &text, true);
                block.push_str("</p>");
                block
            }
        })
    }))
}

/// File Share exports the concatenation of the Document's readable top-level
/// blocks, not the editor's normalization or the stored HTML verbatim.
pub fn materialize_file_html(source: &str, max_block_chars: usize) -> Result<String, Error> {
    let mut output = String::new();
    for block in file_html_blocks(source)? {
        if block.chars().count() > max_block_chars {
            return Err(Error::invalid("A serialized block exceeds the file read limit."));
        }
        output.push_str(&block);
    }
    Ok(output)
}

pub fn visible_text(html: &str, include_link_targets: bool) -> Result<String, Error> {
    project_document_text(html, include_link_targets, |source| parse(source, Profile::Document, true))
}

/// Extract plain text from a stored Document without interpreting presentation
/// metadata. This is not a validator and must not be used to admit or render HTML.
pub fn visible_stored_document_text(html: &str, include_link_targets: bool) -> Result<String, Error> {
    project_document_text(html, include_link_targets, tree::parse_stored_document_text)
}

fn project_document_text(
    html: &str, include_link_targets: bool, read: impl FnOnce(&str) -> Result<Node, Error>,
) -> Result<String, Error> {
    const ARCHIVED: &str = r#"<pre data-html-page="true"><code class="language-html">"#;
    if let Some(tail) = html.strip_prefix(ARCHIVED) {
        let literal = format!(r#"<pre><code class="language-html">{tail}"#);
        return Ok(read(&literal)?.visible(include_link_targets));
    }
    Ok(read(html)?.visible(include_link_targets))
}

fn markdown_parser() -> markdown_it::MarkdownIt {
    let mut parser = markdown_it::MarkdownIt::new();
    markdown_it::plugins::cmark::add(&mut parser);
    markdown_it::plugins::extra::tables::add(&mut parser);
    parser
}

fn markdown(source: &str) -> String {
    static PARSER: LazyLock<markdown_it::MarkdownIt> = LazyLock::new(markdown_parser);
    PARSER.parse(source).render()
}

fn literal_rich_text(source: &str, limit_length: bool) -> Result<String, Error> {
    if source.contains('\0') {
        // PostgreSQL TEXT cannot contain this. Other callers must not depend
        // on a tokenizer silently dropping it from an authored objective.
        return Err(Error::unsupported("NUL in serialized editorial content."));
    }

    // Nothing from the input is markup. The only elements generated are
    // paragraphs, so there is no policy or interpreted URI to delegate to
    // the tokenizer. Keep the historical HTML5 CR conversion *inside* each
    // paragraph: splitting CRLF first intentionally leaves an internal LF.
    let mut html = String::new();
    let mut text = Node::default();
    let mut quoted_size = 0;
    let mut sanitized_size = 0;
    for (index, line) in source.split('\n').enumerate() {
        if index == tree::MAX_NODES {
            return Err(Error::invalid("Editorial structure exceeds its limit."));
        }
        if limit_length {
            // Python first uses html.escape (including quotes). The HTML5
            // sanitizer then emits NBSP as &nbsp; before the strict reparse.
            quoted_size += 7 + line.len();
            sanitized_size += 7 + line.len();
            for character in line.chars() {
                match character {
                    '"' | '\'' => quoted_size += 5,
                    '&' => { quoted_size += 4; sanitized_size += 4; }
                    '<' | '>' => { quoted_size += 3; sanitized_size += 3; }
                    '\u{a0}' => sanitized_size += 4,
                    _ => {}
                }
            }
            if quoted_size > MAX_RICH_TEXT_HTML_BYTES || sanitized_size > MAX_RICH_TEXT_HTML_BYTES {
                return Err(Error::invalid("Serialized HTML exceeds its byte limit."));
            }
        }
        let line = line.replace('\r', "\n");
        html.push_str("<p>");
        tree::escaped(&mut html, &line, false);
        html.push_str("</p>");
        if limit_length {
            text.children.push(Child::Element(Node {
                tag: "p".into(), children: vec![Child::Text(line)], ..Node::default()
            }));
        }
    }
    if limit_length && text.visible(false).chars().count() > MAX_TEXT_CHARS {
        return Err(Error::invalid("Visible text exceeds its character limit."));
    }
    Ok(if source.trim_matches(tree::space).is_empty() { String::new() } else { html })
}

pub fn convert_to_html(source: &str, format: Format, profile: Profile, limit_length: bool) -> Result<String, Error> {
    let rendered = match format {
        Format::Html => return normalize_html(source, profile, limit_length),
        Format::Markdown => markdown(source),
        Format::PlainText if profile == Profile::RichText => return literal_rich_text(source, limit_length),
        Format::PlainText => {
            let mut html = String::new();
            for line in source.split('\n') {
                html.push_str("<p>");
                tree::escaped(&mut html, line, false);
                html.push_str("</p>");
            }
            html
        }
    };
    normalize_html(&rendered, profile, limit_length)
}

pub fn convert_legacy_markdown(source: &str, profile: Profile) -> Result<LegacyConversion, Error> {
    let rendered = markdown(source);
    check_size(&rendered, profile, true)?;
    let mut root = tree::parse(&rendered, profile, true)?;
    let downgraded = tree::repair_legacy_links(&mut root);
    Ok(LegacyConversion {
        html: canonicalize(root, profile, true)?,
        warnings: vec![LEGACY_LINK_WARNING; downgraded],
    })
}
