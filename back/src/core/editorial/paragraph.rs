//! The paragraph-only subset shared by Work and Memory editorial writes.

const MAX_INPUT_CHARS: usize = 100_000;

pub(crate) struct Paragraph {
    pub html: String,
    pub visible: String,
}

pub(crate) fn editorial_html(value: &str) -> Option<String> {
    paragraph(value).map(|paragraph| paragraph.html)
}

pub(crate) fn paragraph(value: &str) -> Option<Paragraph> {
    if value.contains('\0') || value.chars().count() > MAX_INPUT_CHARS {
        return None;
    }
    let value = value.replace("\r\n", "\n").replace('\r', "\n");
    let mut remaining = value.as_str();
    let mut fragment = Fragment::default();
    while let Some(first) = remaining.chars().next() {
        match first {
            '<' if opens_markup(remaining) => {
                let (tag, rest) = remaining[1..].split_once('>')?;
                fragment.tag(tag)?;
                remaining = rest;
            }
            '&' => {
                let (character, length) = entity(remaining)?;
                fragment.text(character);
                remaining = &remaining[length..];
            }
            character => {
                fragment.text(character);
                remaining = &remaining[character.len_utf8()..];
            }
        }
    }
    if fragment.explicit {
        return None;
    }
    fragment.finish_paragraph();
    let text = fragment.visible.trim();
    if text.is_empty() || text.contains("![") || has_reference(text) {
        return None;
    }
    Some(Paragraph {
        html: fragment.html,
        visible: text.to_owned(),
    })
}

#[derive(Default)]
struct Fragment {
    html: String,
    paragraph: String,
    visible: String,
    paragraph_visible: String,
    explicit: bool,
    previous_space: bool,
}

impl Fragment {
    fn tag(&mut self, tag: &str) -> Option<()> {
        self.previous_space = false;
        let tag = tag.trim_end_matches(|c: char| c.is_ascii_whitespace());
        if tag.eq_ignore_ascii_case("p") && !self.explicit {
            self.finish_paragraph();
            self.explicit = true;
        } else if tag.eq_ignore_ascii_case("/p") && self.explicit {
            self.finish_paragraph();
            self.explicit = false;
        } else if tag
            .strip_suffix('/')
            .map(|name| name.trim_end_matches(|c: char| c.is_ascii_whitespace()))
            .unwrap_or(tag)
            .eq_ignore_ascii_case("br")
        {
            self.paragraph.push_str("<br>");
            self.paragraph_visible.push('\n');
        } else {
            return None;
        }
        Some(())
    }

    fn text(&mut self, character: char) {
        let is_space = character.is_whitespace();
        if !is_space || !self.previous_space {
            self.paragraph_visible
                .push(if is_space { ' ' } else { character });
        }
        self.previous_space = is_space;
        match character {
            '&' => self.paragraph.push_str("&amp;"),
            '<' => self.paragraph.push_str("&lt;"),
            '>' => self.paragraph.push_str("&gt;"),
            _ => self.paragraph.push(character),
        }
    }

    fn finish_paragraph(&mut self) {
        if self.explicit || !self.paragraph.trim().is_empty() {
            self.html.push_str("<p>");
            self.html.push_str(&self.paragraph);
            self.html.push_str("</p>");
            self.visible.push_str(&self.paragraph_visible);
            self.visible.push('\n');
        }
        self.paragraph.clear();
        self.paragraph_visible.clear();
    }
}

fn opens_markup(value: &str) -> bool {
    value
        .as_bytes()
        .get(1)
        .copied()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || matches!(byte, b'/' | b'!' | b'?'))
}

fn entity(value: &str) -> Option<(char, usize)> {
    let name = &value[1..];
    let length = name
        .bytes()
        .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'#')
        .count();
    let token = &name[..length];
    let character = match token {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "#39" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        _ => None,
    };
    if length > 0 && name.as_bytes().get(length) == Some(&b';') {
        return Some((character?, length + 2));
    }
    if token.starts_with('#') || character.is_some() {
        return None;
    }
    Some(('&', 1))
}

fn has_reference(text: &str) -> bool {
    // Work execution scope resolves scheme://target references in the decoded
    // demand. This tool-free path does not admit a source that would add grants.
    text.match_indices("://").any(|(position, _)| {
        let scheme = text[..position]
            .rsplit(|character: char| {
                !(character.is_ascii_alphanumeric() || matches!(character, '+' | '.' | '-'))
            })
            .next()
            .unwrap_or_default();
        scheme.bytes().any(|byte| byte.is_ascii_alphabetic())
            && text[position + 3..]
                .chars()
                .next()
                .is_some_and(|character| {
                    !character.is_whitespace() && !matches!(character, '<' | '>' | '\'' | '"')
                })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_paragraphs_and_preserves_text_as_text() {
        for (input, expected) in [
            ("Résumé R&D : 2 < 3", "<p>Résumé R&amp;D : 2 &lt; 3</p>"),
            (
                "<P>Un<BR />Deux</P>\r\n<p>Trois</p>",
                "<p>Un<br>Deux</p><p>Trois</p>",
            ),
            (
                "Avant<p>&quot;Et l&#39;après&quot; &amp; fin</p>",
                "<p>Avant</p><p>\"Et l'après\" &amp; fin</p>",
            ),
            (
                "<p>&amp;lt; ne forme pas une balise</p>",
                "<p>&amp;lt; ne forme pas une balise</p>",
            ),
        ] {
            assert_eq!(editorial_html(input).as_deref(), Some(expected));
            assert_eq!(editorial_html(expected).as_deref(), Some(expected));
        }
    }

    #[test]
    fn refuses_unsupported_editorial_content_without_discarding_it() {
        for input in [
            "<p><br>&nbsp;</p>",
            "<p class=\"synthetic\">Texte</p>",
            "<p><p>Texte</p></p>",
            "<p>Texte",
            "<p>Texte<br onmouseover=\"f()\"></p>",
            "<p><script>Texte</script></p>",
            "Texte &copy;",
            "Texte &lt",
            "Texte &#58;",
            "Consulter document://demo",
            "<p>Consulter galaris://work/demo?x=1&amp;y=2</p>",
            "![image](local)",
        ] {
            assert_eq!(editorial_html(input), None, "{input:?}");
        }
        assert!(editorial_html(&"é".repeat(MAX_INPUT_CHARS)).is_some());
        assert!(editorial_html(&"é".repeat(MAX_INPUT_CHARS + 1)).is_none());
    }
}
