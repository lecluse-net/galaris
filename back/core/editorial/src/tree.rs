use crate::{Error, Profile, policy, uri};
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
    states::RawKind,
};
use regex::Regex;
use std::{cell::RefCell, collections::BTreeMap, sync::LazyLock};

pub(crate) const MAX_NODES: usize = 50_000;
const MAX_DEPTH: usize = 64;

#[derive(Debug)]
pub(crate) enum Child {
    Element(Node),
    Text(String),
}

#[derive(Default, Debug)]
pub(crate) struct Node {
    pub(crate) tag: String,
    pub(crate) attrs: BTreeMap<String, String>,
    pub(crate) children: Vec<Child>,
}

pub(crate) fn space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

pub(crate) fn escaped(out: &mut String, text: &str, attribute: bool) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\'' if attribute => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
}

impl Node {
    pub(crate) fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.get(key).map(String::as_str)
    }

    fn serialize(&self, out: &mut String) {
        if !self.tag.is_empty() {
            out.push('<');
            out.push_str(&self.tag);
            for (key, value) in &self.attrs {
                out.push(' ');
                out.push_str(key);
                out.push_str("=\"");
                escaped(out, value, true);
                out.push('"');
            }
            out.push('>');
            if policy::has(policy::VOID, &self.tag) {
                return;
            }
        }
        for child in &self.children {
            match child {
                Child::Element(child) => child.serialize(out),
                Child::Text(text) if policy::has("script style", &self.tag) => out.push_str(text),
                Child::Text(text) => escaped(out, text, false),
            }
        }
        if !self.tag.is_empty() {
            out.push_str("</");
            out.push_str(&self.tag);
            out.push('>');
        }
    }

    pub(crate) fn html(&self) -> String {
        let mut html = String::new();
        self.serialize(&mut html);
        html
    }

    fn visit(&self, before: bool, links: bool) -> String {
        static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"[\s\x{1c}-\x{1f}]+").expect("static editorial whitespace grammar")
        });
        if policy::has("script style", &self.tag) {
            return String::new();
        }
        let pre = before || self.tag == "pre";
        if self.tag == "img" {
            return self.attr("alt").unwrap_or_default().into();
        }
        if self.tag == "br" {
            return "\n".into();
        }
        if self.tag == "ol" {
            let start = self.attr("start").and_then(|value| value.parse::<i64>().ok()).unwrap_or(1);
            return self.children.iter().filter_map(|child| match child {
                Child::Element(child) => Some(child),
                _ => None,
            }).enumerate().map(|(index, child)| {
                let value = child.visit(false, links);
                format!("{}. {}", start.saturating_add(index as i64), value.strip_prefix("• ").unwrap_or(&value))
            }).collect();
        }
        let text: String = self.children.iter().map(|child| match child {
            Child::Element(child) => child.visit(pre, links),
            Child::Text(text) if pre => text.clone(),
            Child::Text(text) => WHITESPACE.replace_all(text, " ").into_owned(),
        }).collect();
        if links && self.tag == "a"
            && let Some(href) = self.attr("href").filter(|href| !href.is_empty() && *href != text)
        {
            return if text.is_empty() { href.into() } else { format!("{text} ({href})") };
        }
        if self.tag == "li" {
            return format!("• {}\n", text.trim_matches(space));
        }
        if policy::has("td th", &self.tag) {
            return format!("{text}\t");
        }
        if policy::has("p pre blockquote figure figcaption caption tr ul ol hr h1 h2 h3 h4 h5 h6", &self.tag) {
            format!("{text}\n")
        } else {
            text
        }
    }

    pub(crate) fn visible(&self, links: bool) -> String {
        self.visit(false, links).trim_matches(space).into()
    }

    pub(crate) fn any(&self, predicate: &impl Fn(&Node) -> bool) -> bool {
        predicate(self) || self.children.iter().any(|child| {
            matches!(child, Child::Element(element) if element.any(predicate))
        })
    }

    pub(crate) fn walk_mut(&mut self, visitor: &mut impl FnMut(&mut Node)) {
        visitor(self);
        for child in &mut self.children {
            if let Child::Element(child) = child {
                child.walk_mut(visitor);
            }
        }
    }

    pub(crate) fn compact(&mut self) {
        self.walk_mut(&mut |node| {
            if node.tag.is_empty() || policy::has("ul ol table thead tbody tfoot tr", &node.tag) {
                node.children.retain(|child| {
                    !matches!(child, Child::Text(text) if text.trim_matches(space).is_empty())
                });
            }
        });
        let mut buffer = Vec::new();
        let mut blocks = Vec::new();
        let flush = |buffer: &mut Vec<Child>, blocks: &mut Vec<Child>| {
            if !buffer.is_empty() {
                blocks.push(Child::Element(Node {
                    tag: "p".into(), children: std::mem::take(buffer), ..Node::default()
                }));
            }
        };
        for child in std::mem::take(&mut self.children) {
            if matches!(&child, Child::Element(node) if policy::has(
                "p h1 h2 h3 h4 h5 h6 pre blockquote ul ol table figure hr img", &node.tag,
            )) {
                flush(&mut buffer, &mut blocks);
                blocks.push(child);
            } else {
                buffer.push(child);
            }
        }
        flush(&mut buffer, &mut blocks);
        self.children = blocks;
    }
}

struct Tree {
    stack: Vec<Node>,
    count: usize,
    duplicate: bool,
    failure: Option<Error>,
    profile: Profile,
    legacy_links: bool,
    historical_text: bool,
    stored_text_projection: bool,
}

struct Sink(RefCell<Tree>);

fn canonical_tag(tag: &str) -> &str {
    match tag { "b" => "strong", "i" => "em", "del" => "s", _ => tag }
}

impl Tree {
    fn close(&mut self, tag: &str) -> Result<(), Error> {
        if policy::has(policy::VOID, tag) {
            return Ok(());
        }
        if self.stack.len() < 2 || self.stack.last().is_none_or(|node| node.tag != tag) {
            return Err(Error::invalid("HTML must contain complete, correctly nested blocks."));
        }
        let node = self.stack.pop().expect("checked node exists");
        if node.attrs.contains_key("data-math") {
            let mut size = 0;
            for child in &node.children {
                let Child::Text(text) = child else {
                    return Err(Error::invalid("An equation must contain only LaTeX text."));
                };
                size += text.chars().count();
            }
            if size > 10_000 {
                return Err(Error::invalid("An equation exceeds its character limit."));
            }
        }
        self.stack.last_mut().expect("root exists").children.push(Child::Element(node));
        Ok(())
    }

    fn token(&mut self, token: Token) -> Result<TokenSinkResult<()>, Error> {
        match token {
            Token::ParseError(error) if error.to_ascii_lowercase().contains("duplicate attribute") => {
                self.duplicate = true;
            }
            Token::ParseError(error) if self.historical_text && historical_input_warning(&error) => (),
            // Python preserved this noncharacter in stored Document text. Keep
            // those bytes in the plain-text projection, never in the write policy.
            Token::ParseError(error) if self.stored_text_projection && error == "Bad character \u{fffe}" => (),
            Token::ParseError(_) => return Err(Error::unsupported(
                "HTML tokenizer recovery requires the historical editorial policy.",
            )),
            Token::TagToken(token) => {
                let tag = canonical_tag(token.name.as_ref());
                if token.kind == TagKind::EndTag {
                    self.close(tag)?;
                    return Ok(TokenSinkResult::Continue);
                }
                self.count += 1;
                if self.count > MAX_NODES || self.stack.len() > MAX_DEPTH {
                    return Err(Error::invalid("Editorial structure exceeds its limit."));
                }
                let document = self.profile == Profile::Document;
                if !(policy::has(policy::TAGS, tag) && (tag != "img" || document)
                    || document && policy::has(policy::DOCUMENT_TAGS, tag)) {
                    return Err(Error::invalid(format!("Element '{tag}' is not allowed in this content profile.")));
                }
                if std::mem::take(&mut self.duplicate) {
                    return Err(policy::duplicate_attribute(self.profile, tag,
                        token.attrs.into_iter().map(|attribute| attribute.name.local.to_string())));
                }
                let mut node = Node { tag: tag.into(), ..Node::default() };
                for attribute in token.attrs {
                    let key = attribute.name.local.as_ref();
                    // This projection never renders or returns the attribute value.
                    if self.stored_text_projection && policy::has(policy::REFERENCE_ATTRIBUTES, key) {
                        continue;
                    }
                    if self.historical_text && attribute.value.chars().any(legacy_text_control)
                        || self.stored_text_projection && attribute.value.contains('\u{fffe}')
                    {
                        return Err(Error::unsupported("Editorial control characters in attributes require the original renderer."));
                    }
                    let historical_empty = self.historical_text && tag == "a" && key == "href"
                        && crate::historical_links::empty_legacy_delimiters(attribute.value.as_ref());
                    let value = policy::attribute(tag, key, attribute.value.as_ref(), self.profile,
                        self.legacy_links || historical_empty)?;
                    node.attrs.insert(key.into(), value);
                }
                if tag == "a" && node.attr("target") == Some("_blank") {
                    node.attrs.insert("rel".into(), "noopener noreferrer".into());
                }
                if tag == "img" && !node.attrs.contains_key("src") {
                    return Err(Error::invalid("An image requires an attachment reference."));
                }
                if policy::has(policy::VOID, tag) {
                    self.stack.last_mut().expect("root exists").children.push(Child::Element(node));
                } else {
                    self.stack.push(node);
                    if token.self_closing {
                        self.close(tag)?;
                    } else if tag == "script" {
                        return Ok(TokenSinkResult::RawData(RawKind::ScriptData));
                    } else if tag == "style" {
                        return Ok(TokenSinkResult::RawData(RawKind::Rawtext));
                    }
                }
            }
            Token::CharacterTokens(text) => {
                let children = &mut self.stack.last_mut().expect("root exists").children;
                if let Some(Child::Text(last)) = children.last_mut() {
                    last.push_str(text.as_ref());
                } else {
                    children.push(Child::Text(text.to_string()));
                }
            }
            Token::CommentToken(_) => return Err(Error::invalid("Comments are not editorial content.")),
            Token::DoctypeToken(_) => return Err(Error::invalid("Full HTML documents are not editorial fragments.")),
            Token::NullCharacterToken => return Err(Error::unsupported("NUL in serialized editorial content.")),
            _ => (),
        }
        Ok(TokenSinkResult::Continue)
    }
}

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut tree = self.0.borrow_mut();
        if tree.failure.is_none() {
            match tree.token(token) {
                Ok(behavior) => return behavior,
                Err(error) => tree.failure = Some(error),
            }
        }
        TokenSinkResult::Continue
    }
}

pub(crate) fn parse(html: &str, profile: Profile, legacy_links: bool) -> Result<Node, Error> {
    parse_impl(html, profile, legacy_links, false, false)
}

pub(crate) fn parse_historical_markdown(html: &str, profile: Profile, legacy_links: bool) -> Result<Node, Error> {
    parse_impl(html, profile, legacy_links, true, false)
}

pub(crate) fn parse_stored_document_text(html: &str) -> Result<Node, Error> {
    parse_impl(html, Profile::Document, false, false, true)
}

fn legacy_text_control(ch: char) -> bool {
    matches!(ch as u32, 0x01..=0x08 | 0x0B | 0x0E..=0x1F | 0x7F..=0x9F | 0xFDD0..=0xFDEF)
        || (ch as u32 & 0xFFFE) == 0xFFFE
}

fn historical_input_warning(error: &str) -> bool {
    // html5ever emits this exact message only for its raw input-stream
    // warning. The separate "Bad character" syntax error is still fatal.
    let mut chars = error.strip_prefix("Bad character ").unwrap_or_default().chars();
    chars.next().is_some_and(legacy_text_control) && chars.next().is_none()
}

fn parse_impl(html: &str, profile: Profile, legacy_links: bool, historical_text: bool, stored_text_projection: bool) -> Result<Node, Error> {
    // html5ever normalizes CRs; do not silently change archival source bytes.
    if !historical_text && html.contains('\r') {
        return Err(Error::unsupported("Carriage returns require the historical editorial policy."));
    }
    let sink = Sink(RefCell::new(Tree {
        stack: vec![Node::default()], count: 0, duplicate: false, failure: None, profile, legacy_links, historical_text, stored_text_projection,
    }));
    let tokenizer = Tokenizer::new(sink, TokenizerOpts { exact_errors: true, ..TokenizerOpts::default() });
    let input = BufferQueue::default();
    input.push_back(html.into());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let mut tree = tokenizer.sink.0.into_inner();
    if let Some(error) = tree.failure {
        return Err(error);
    }
    if tree.stack.len() != 1 {
        return Err(Error::invalid("HTML contains an unclosed element."));
    }
    Ok(tree.stack.pop().expect("root exists"))
}

pub(crate) fn repair_legacy_links(root: &mut Node) -> usize {
    let mut count = 0;
    root.walk_mut(&mut |node| {
        if node.tag == "a" && node.attr("href").is_some_and(|href| uri::link(href).is_none()) {
            node.tag = "span".into();
            node.attrs.clear();
            count += 1;
        }
    });
    count
}
