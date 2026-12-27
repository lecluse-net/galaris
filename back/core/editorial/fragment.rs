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

    /// Keep the destination of a link as inert text in the prompt.
    pub(super) fn project_links(&mut self) {
        self.0.visit_mut(|node| {
            if node.tag == "a"
                && let Some(href) = node
                    .attributes
                    .get("href")
                    .filter(|value| !value.is_empty())
            {
                node.children.push(Child::Text(format!(" ({href})")));
            }
        });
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

    pub(crate) fn subtree(&self) -> impl Iterator<Item = Element<'a>> + use<'a> {
        self.0.nodes().map(Element)
    }

    pub(crate) fn elements(&self) -> impl DoubleEndedIterator<Item = Element<'a>> + use<'a> {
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

// Traversal and destruction use heap-backed stacks. The size of an author's
// nested document never determines the amount of Rust call stack required.
impl Drop for Node {
    fn drop(&mut self) {
        let mut pending = std::mem::take(&mut self.children);
        while let Some(child) = pending.pop() {
            if let Child::Element(mut node) = child {
                pending.append(&mut node.children);
            }
        }
    }
}

enum Event<'a> {
    Start(&'a Node),
    Text(&'a str, &'a str),
    End(&'a Node),
}

impl Node {
    fn events(&self) -> impl Iterator<Item = Event<'_>> {
        let mut stack = vec![(self, self.children.iter())];
        let mut first = true;
        std::iter::from_fn(move || {
            if std::mem::take(&mut first) {
                return Some(Event::Start(self));
            }
            let (node, children) = stack.last_mut()?;
            Some(match children.next() {
                Some(Child::Element(child)) => {
                    stack.push((child, child.children.iter()));
                    Event::Start(child)
                }
                Some(Child::Text(text)) => Event::Text(text, &node.tag),
                None => Event::End(stack.pop()?.0),
            })
        })
    }

    fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.events().filter_map(|event| match event {
            Event::Start(node) => Some(node),
            _ => None,
        })
    }

    fn visit_mut(&mut self, mut visit: impl FnMut(&mut Node)) {
        let mut pending = vec![self];
        while let Some(node) = pending.pop() {
            visit(node);
            pending.extend(
                node.children
                    .iter_mut()
                    .rev()
                    .filter_map(|child| match child {
                        Child::Element(node) => Some(node),
                        Child::Text(_) => None,
                    }),
            );
        }
    }

    fn collect_images(&self, images: &mut BTreeSet<String>) -> Result<(), FragmentError> {
        for node in self.nodes() {
            if node.tag == "img"
                && let Some(src) = node.attributes.get("src")
            {
                images.insert(src.clone());
            }
            // The attribute validator forbids recursive cards and images.
            for key in ["data-resource-image", "data-resource-card"] {
                if let Some(source) = node.attributes.get(key) {
                    parse_fragment(source, Profile::Document)?
                        .0
                        .collect_images(images)?;
                }
            }
        }
        Ok(())
    }

    fn serialize(&self, out: &mut String) {
        for event in self.events() {
            match event {
                Event::Start(node) if !node.tag.is_empty() => {
                    out.push('<');
                    out.push_str(&node.tag);
                    for (name, value) in &node.attributes {
                        out.push(' ');
                        out.push_str(name);
                        out.push_str("=\"");
                        escape(value, out, true);
                        out.push('"');
                    }
                    out.push('>');
                }
                Event::Text(text, "script" | "style") => out.push_str(text),
                Event::Text(text, _) => escape(text, out, false),
                Event::End(node) if !node.tag.is_empty() && !VOID.contains(&node.tag.as_str()) => {
                    out.push_str("</");
                    out.push_str(&node.tag);
                    out.push('>');
                }
                _ => {}
            }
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
) -> Result<Fragment, FragmentError> {
    parse(input, profile, false)
}

pub(super) fn parse_instruction(input: &str) -> Result<Fragment, FragmentError> {
    parse(input, Profile::RichText, true)
}

fn parse(input: &str, profile: Profile, inert_images: bool) -> Result<Fragment, FragmentError> {
    let mut stack = vec![Node::default()];
    for token in Tokens::new(input) {
        match token {
            Token::Start { tag, attrs, ended } => {
                let tag = canonical_tag(&tag);
                if inert_images && tag == "img" {
                    // This is a label, never a fetch. Drop every active attribute
                    // before validating or serializing the surrounding RichText.
                    let field = |key| {
                        attrs
                            .iter()
                            .find(|(k, _)| k == key)
                            .map_or("", |(_, value)| value.as_str())
                    };
                    let label = format!("![{}]({})", field("alt"), field("src"));
                    stack.last_mut().unwrap().children.push(Child::Text(label));
                    continue;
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
                if node.attributes.contains_key("data-math")
                    && node
                        .children
                        .iter()
                        .any(|child| matches!(child, Child::Element(_)))
                {
                    return Err(FragmentError::new(
                        "An equation must contain only LaTeX text.",
                    ));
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
