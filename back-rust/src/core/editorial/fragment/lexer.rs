use markup5ever::data::{C1_REPLACEMENTS, NAMED_ENTITIES};

pub(super) enum Token {
    Start {
        tag: String,
        attrs: Vec<(String, String)>,
        ended: bool,
    },
    End(String),
    Text(String),
    Document,
    Comment,
}

pub(super) struct Tokens<'a> {
    input: &'a str,
    raw: Option<&'static str>,
}

impl<'a> Tokens<'a> {
    pub(super) fn new(input: &'a str) -> Self {
        Self { input, raw: None }
    }

    fn take(&mut self, length: usize) -> &'a str {
        let (prefix, rest) = self.input.split_at(length);
        self.input = rest;
        prefix
    }
}

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        loop {
            let input = self.input;
            if input.is_empty() {
                return None;
            }
            if let Some(raw) = self.raw {
                let found = input
                    .match_indices("</")
                    .find_map(|(index, _)| {
                        let tail = &input[index + 2..];
                        if tail.get(..raw.len())?.eq_ignore_ascii_case(raw)
                            && tail
                                .as_bytes()
                                .get(raw.len())
                                .is_some_and(|&ch| ascii_space(ch) || b"/>".contains(&ch))
                            && read_tag(tail).is_some()
                        {
                            Some(index)
                        } else {
                            None
                        }
                    })
                    .unwrap_or(input.len());
                if found != 0 {
                    let text = self.take(found);
                    return Some(Token::Text(if raw == "textarea" {
                        unescape(text, false)
                    } else {
                        text.to_owned()
                    }));
                }
                self.raw = None;
            }
            if input.starts_with("<!") {
                if input
                    .get(..9)
                    .is_some_and(|tag| tag.eq_ignore_ascii_case("<!doctype"))
                {
                    self.input = "";
                    return Some(Token::Document);
                }
                self.input = "";
                return Some(Token::Comment);
            }
            if input.starts_with("<?") {
                // Processing instructions do not contribute to the editorial tree.
                self.take(input.find('>').map_or(input.len(), |index| index + 1));
                continue;
            }
            if let Some(end) = input.strip_prefix("</") {
                if end.starts_with('>') {
                    self.take(3);
                    continue;
                }
                if end.is_empty() {
                    return Some(Token::Text(self.take(input.len()).to_owned()));
                }
                if let Some(tag) = read_tag(end) {
                    self.take(tag.read + 2);
                    return Some(Token::End(tag.name));
                }
                self.input = "";
                if !end.as_bytes()[0].is_ascii_alphabetic() {
                    return Some(Token::Comment);
                }
                return None;
            } else if let Some(start) = input.strip_prefix('<')
                && start
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphabetic)
            {
                let Some(tag) = read_tag(start) else {
                    // The pinned lexical parser discards a truncated tag at EOF.
                    // Do not repeatedly scan its unterminated attributes.
                    self.input = "";
                    return None;
                };
                self.take(tag.read + 1);
                if !tag.ended {
                    self.raw = match tag.name.as_str() {
                        "script" => Some("script"),
                        "style" => Some("style"),
                        "textarea" => Some("textarea"),
                        _ => None,
                    };
                }
                return Some(Token::Start {
                    tag: tag.name,
                    attrs: tag.attributes,
                    ended: tag.ended,
                });
            }
            let text_len = input
                .match_indices('<')
                .find_map(|(index, _)| {
                    (index > 0
                        && input
                            .as_bytes()
                            .get(index + 1)
                            .is_some_and(|ch| ch.is_ascii_alphabetic() || b"/!?".contains(ch)))
                    .then_some(index)
                })
                .unwrap_or(input.len());
            return Some(Token::Text(unescape(self.take(text_len), false)));
        }
    }
}

struct Tag {
    name: String,
    attributes: Vec<(String, String)>,
    ended: bool,
    read: usize,
}

fn ascii_space(ch: u8) -> bool {
    matches!(ch, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn read_tag(input: &str) -> Option<Tag> {
    let bytes = input.as_bytes();
    if !bytes.first()?.is_ascii_alphabetic() {
        return None;
    }
    let mut at = bytes
        .iter()
        .position(|&b| ascii_space(b) || b"/>".contains(&b))?;
    let name = input[..at].to_lowercase();
    let mut attributes = Vec::new();
    loop {
        match *bytes.get(at)? {
            b'>' => {
                return Some(Tag {
                    name,
                    attributes,
                    ended: false,
                    read: at + 1,
                });
            }
            b'/' if bytes.get(at + 1) == Some(&b'>') => {
                return Some(Tag {
                    name,
                    attributes,
                    ended: true,
                    read: at + 2,
                });
            }
            b'/' => at += 1,
            byte if ascii_space(byte) => at += 1,
            _ => {
                let start = at;
                at += 1;
                while bytes
                    .get(at)
                    .is_some_and(|&b| !ascii_space(b) && !b"/=>".contains(&b))
                {
                    at += 1;
                }
                let attr = input[start..at].to_lowercase();
                let mut value = "";
                while bytes.get(at).is_some_and(|&b| ascii_space(b)) {
                    at += 1;
                }
                if bytes.get(at) == Some(&b'=') {
                    at += 1;
                    while bytes.get(at).is_some_and(|&b| ascii_space(b)) {
                        at += 1;
                    }
                    match *bytes.get(at)? {
                        delim @ (b'\'' | b'"') => {
                            at += 1;
                            let length = bytes.get(at..)?.iter().position(|&b| b == delim)?;
                            value = &input[at..at + length];
                            at += length + 1;
                        }
                        _ => {
                            let start = at;
                            while bytes.get(at).is_some_and(|&b| !ascii_space(b) && b != b'>') {
                                at += 1;
                            }
                            value = &input[start..at];
                        }
                    }
                }
                attributes.push((attr, unescape(value, true)));
            }
        }
    }
}

pub(super) fn escape(text: &str, out: &mut String, quotes: bool) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if quotes => out.push_str("&quot;"),
            '\'' if quotes => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
}

fn unescape(mut text: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(text.len());
    while let Some(index) = text.find('&') {
        out.push_str(&text[..index]);
        text = &text[index + 1..];
        if let Some((length, ch)) = numeric(text) {
            out.extend(ch);
            text = &text[length..];
        } else if let Some((length, (first, second))) = named(text, attribute) {
            out.extend(char::from_u32(first));
            if second != 0 {
                out.extend(char::from_u32(second));
            }
            text = &text[length..];
        } else {
            out.push('&');
        }
    }
    out.push_str(text);
    out
}

fn numeric(text: &str) -> Option<(usize, Option<char>)> {
    let raw = text.strip_prefix('#')?;
    let (radix, digits, prefix) = if let Some(rest) = raw.strip_prefix(['x', 'X']) {
        (16, rest, 2)
    } else {
        (10, raw, 1)
    };
    let mut count = 0;
    let mut value = 0u32;
    for byte in digits.bytes() {
        let Some(digit) = char::from(byte).to_digit(radix) else {
            break;
        };
        count += 1;
        value = value.saturating_mul(radix).saturating_add(digit);
    }
    if count == 0 {
        return None;
    }
    count += prefix;
    if text.as_bytes().get(count) == Some(&b';') {
        count += 1;
    }
    let ch = match value {
        0 | 0xd800..=0xdfff | 0x110000.. => Some('\u{fffd}'),
        0x80..=0x9f => C1_REPLACEMENTS[(value - 0x80) as usize].or_else(|| char::from_u32(value)),
        0x01..=0x08 | 0x0b | 0x0e..=0x1f | 0x7f | 0xfdd0..=0xfdef => None,
        _ if value & 0xffff >= 0xfffe => None,
        _ => char::from_u32(value),
    };
    Some((count, ch))
}

fn named(text: &str, attribute: bool) -> Option<(usize, (u32, u32))> {
    let mut name_len = text
        .bytes()
        .take_while(u8::is_ascii_alphanumeric)
        .take(33)
        .count();
    if name_len == 0 {
        return None;
    }
    match text.as_bytes().get(name_len) {
        Some(b';') => name_len += 1,
        Some(b'=') if attribute => return None,
        _ => {}
    }
    // Attribute names must match the complete reference. Text may decode the
    // longest legacy prefix, for example `&copycat` becomes `©cat`.
    let min = if attribute { name_len } else { 2 };
    (min..=name_len).rev().find_map(|length| {
        let pair = *NAMED_ENTITIES.get(&text[..length])?;
        (pair.0 != 0).then_some((length, pair))
    })
}
