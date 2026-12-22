//! Version-one editorial fragments, validated lexically before HTML5 repair.
//!
//! The interactive Document profile is source-preserving and must be displayed
//! only in its opaque sandbox. Ammonia is reserved for the inert branch.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

mod attributes;
mod lexer;
pub(crate) fn escape_text(text: &str) -> String {
    let mut result = String::new();
    lexer::escape(text, &mut result, true);
    result
}
mod links;
mod normalize;

pub(crate) use links::valid_resource_uri;
pub(crate) use normalize::normalize_fragment;

use attributes::{DOCUMENT_TAGS, TAGS, attributes};
use lexer::{Token, Tokens, escape};

const MAX_HTML_BYTES: usize = 2_000_000;
const MAX_NODES: usize = 50_000;
const MAX_DEPTH: usize = 64;
const MAX_EQUATION_CHARS: usize = 10_000;
const VOID: &[&str] = &["br", "hr", "img", "col", "input", "source", "wbr"];

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Profile {
    Document,
    RichText,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct FragmentError(String);

impl FragmentError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for FragmentError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

impl std::error::Error for FragmentError {}

pub(crate) struct Fragment(Node);

/// A read-only view over a validated element, for owning domains which need
/// to inspect metadata in their own fragments without an HTML5 tree repair.
pub(crate) struct Element<'a>(&'a Node);

#[derive(Default)]
struct Node {
    tag: String,
    attributes: BTreeMap<String, String>,
    children: Vec<Child>,
}

enum Child {
    Element(Node),
    Text(String),
}

impl Fragment {
    /// One block per top-level element, preserving text outside elements as paragraphs.
    pub(crate) fn blocks(&self) -> impl Iterator<Item = String> + '_ {
        self.0.children.iter().filter_map(|child| {
            let mut out = String::new();
            match child {
                Child::Element(node) => node.serialize(&mut out),
                Child::Text(text) if !text.trim().is_empty() => {
                    out.push_str("<p>");
                    escape(text, &mut out, false);
                    out.push_str("</p>");
                }
                _ => return None,
            }
            Some(out)
        })
    }

    /// Canonical lexical serialization, not the result of HTML5 sanitization.
    pub(crate) fn serialize_source(&self) -> String {
        let mut out = String::new();
        self.0.serialize(&mut out);
        out
    }

    /// Collect declared attachment locators without resolving or granting access.
    pub(crate) fn image_references(&self) -> Result<BTreeSet<String>, FragmentError> {
        let mut images = BTreeSet::new();
        self.0.collect_images(&mut images)?;
        Ok(images)
    }

    pub(crate) fn elements(&self) -> impl Iterator<Item = Element<'_>> {
        Element(&self.0).elements()
    }

    /// Text-only consumers must also inspect links nested inside blocks.
    pub(crate) fn has_resource_markup(&self) -> bool {
        fn references(element: Element<'_>) -> bool {
            matches!(element.tag(), "a" | "img")
                || element.attributes().iter().any(|(name, value)| {
                    name.starts_with("data-resource-") || value.contains("://")
                })
                || element.elements().any(references)
        }
        self.elements().any(references)
    }

    pub(crate) fn visible_text(&self) -> Result<String, FragmentError> {
        normalize::extract_visible_text(&self.0)
    }
}

impl<'a> Element<'a> {
    pub(crate) fn visible_text(&self) -> Result<String, FragmentError> {
        normalize::extract_visible_text(self.0)
    }

    pub(crate) fn tag(&self) -> &'a str {
        &self.0.tag
    }

    pub(crate) fn attributes(&self) -> &'a BTreeMap<String, String> {
        &self.0.attributes
    }

    pub(crate) fn elements(&self) -> impl Iterator<Item = Element<'a>> + use<'a> {
        self.0.children.iter().filter_map(|child| match child {
            Child::Element(node) => Some(Element(node)),
            Child::Text(_) => None,
        })
    }

    pub(crate) fn text_only(&self) -> Option<String> {
        let mut text = String::new();
        for child in &self.0.children {
            let Child::Text(value) = child else {
                return None;
            };
            text.push_str(value);
        }
        Some(text)
    }
}

impl Node {
    fn collect_images(&self, images: &mut BTreeSet<String>) -> Result<(), FragmentError> {
        if self.tag == "img"
            && let Some(src) = self.attributes.get("src")
        {
            images.insert(src.clone());
        }
        for key in ["data-resource-image", "data-resource-card"] {
            if let Some(source) = self.attributes.get(key) {
                parse_fragment(source, Profile::Document, true)?
                    .0
                    .collect_images(images)?;
            }
        }
        for child in &self.children {
            if let Child::Element(node) = child {
                node.collect_images(images)?;
            }
        }
        Ok(())
    }

    fn serialize(&self, out: &mut String) {
        if !self.tag.is_empty() {
            out.push('<');
            out.push_str(&self.tag);
            for (name, value) in &self.attributes {
                out.push(' ');
                out.push_str(name);
                out.push_str("=\"");
                escape(value, out, true);
                out.push('"');
            }
            out.push('>');
        }
        if VOID.contains(&self.tag.as_str()) {
            return;
        }
        for child in &self.children {
            match child {
                Child::Element(node) => node.serialize(out),
                Child::Text(text) if matches!(self.tag.as_str(), "script" | "style") => {
                    out.push_str(text);
                }
                Child::Text(text) => escape(text, out, false),
            }
        }
        if !self.tag.is_empty() {
            out.push_str("</");
            out.push_str(&self.tag);
            out.push('>');
        }
    }
}

fn canonical_tag(tag: &str) -> &str {
    match tag {
        "b" => "strong",
        "i" => "em",
        "del" => "s",
        _ => tag,
    }
}

/// Check the strict/editorial parse prior to sanitizer normalization.
pub(crate) fn parse_fragment(
    input: &str,
    profile: Profile,
    limit_length: bool,
) -> Result<Fragment, FragmentError> {
    if limit_length && profile == Profile::RichText && input.len() > MAX_HTML_BYTES {
        return Err(FragmentError::new(
            "Serialized HTML exceeds its byte limit.",
        ));
    }
    let mut stack = vec![Node::default()];
    let mut count = 0;
    for token in Tokens::new(input) {
        match token {
            Token::Start { tag, attrs, ended } => {
                let tag = canonical_tag(&tag);
                count += 1;
                if count > MAX_NODES || stack.len() > MAX_DEPTH {
                    return Err(FragmentError::new("Editorial structure exceeds its limit."));
                }
                match profile {
                    Profile::Document if TAGS.contains(&tag) || DOCUMENT_TAGS.contains(&tag) => {}
                    Profile::RichText if tag != "img" && TAGS.contains(&tag) => {}
                    _ => {
                        return Err(FragmentError::new(format!(
                            "Element '{tag}' is not allowed in this content profile."
                        )));
                    }
                }
                let attributes = attributes(tag, attrs, profile)?;
                let node = Node {
                    tag: tag.to_owned(),
                    attributes,
                    children: Vec::new(),
                };
                if VOID.contains(&tag) || ended {
                    stack
                        .last_mut()
                        .unwrap()
                        .children
                        .push(Child::Element(node));
                } else {
                    stack.push(node);
                }
            }
            Token::End(tag) => {
                let tag = canonical_tag(&tag);
                if VOID.contains(&tag) {
                    continue;
                }
                if stack.len() < 2 || stack.last().unwrap().tag != tag {
                    return Err(FragmentError::new(
                        "HTML must contain complete, correctly nested blocks.",
                    ));
                }
                let node = stack.pop().unwrap();
                if node.attributes.contains_key("data-math") {
                    let mut count = 0;
                    for child in &node.children {
                        match child {
                            Child::Element(_) => {
                                return Err(FragmentError::new(
                                    "An equation must contain only LaTeX text.",
                                ));
                            }
                            Child::Text(text) => count += text.chars().count(),
                        }
                    }
                    if count > MAX_EQUATION_CHARS {
                        return Err(FragmentError::new(
                            "An equation exceeds its character limit.",
                        ));
                    }
                }
                stack
                    .last_mut()
                    .unwrap()
                    .children
                    .push(Child::Element(node));
            }
            Token::Text(text) => stack.last_mut().unwrap().children.push(Child::Text(text)),
            Token::Document => {
                return Err(FragmentError::new(
                    "Full HTML documents are not editorial fragments.",
                ));
            }
            Token::Comment => {
                return Err(FragmentError::new("Comments are not editorial content."));
            }
        }
    }
    if stack.len() != 1 {
        return Err(FragmentError::new("HTML contains an unclosed element."));
    }
    Ok(Fragment(stack.pop().unwrap()))
}

#[cfg(test)]
mod tests;
