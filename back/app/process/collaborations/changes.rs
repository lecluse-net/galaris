//! Preserve untouched BPMN, including namespace bindings, vendor extensions and diagrams.
use super::{ApiError, LazyLock, Node, invalid};
use std::collections::BTreeMap;
use std::ops::Range;

pub(super) fn ncname(s: &str) -> bool {
    static NAME: LazyLock<regex::Regex> = LazyLock::new(|| {
        let start = r"A-Z_a-z\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02FF\u0370-\u037D\u037F-\u1FFF\u200C-\u200D\u2070-\u218F\u2C00-\u2FEF\u3001-\uD7FF\uF900-\uFDCF\uFDF0-\uFFFD\x{10000}-\x{EFFFF}";
        regex::Regex::new(&format!(
            r"^[{start}][{start}0-9.\-\u00B7\u0300-\u036F\u203F-\u2040]*$"
        ))
        .unwrap()
    });
    NAME.is_match(s)
}

pub(super) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
        .replace('\r', "&#13;")
        .replace('\n', "&#10;")
        .replace('\t', "&#9;")
}

fn tag<'a>(node: Node<'_, 'a>) -> &'a str {
    let source = &node.document().input_text()[node.range()];
    source[1..]
        .split([' ', '\n', '\t', '\r', '/', '>'])
        .next()
        .unwrap_or_default()
}

pub(super) fn qualified(parent: Node<'_, '_>, kind: &str) -> String {
    match tag(parent).split_once(':') {
        Some((prefix, _)) => format!("{prefix}:{kind}"),
        None => kind.to_owned(),
    }
}

#[derive(Default)]
pub(super) struct Changes {
    edits: Vec<(Range<usize>, String)>,
    empty: BTreeMap<usize, (String, String)>,
}

impl Changes {
    pub(super) fn attribute(&mut self, node: Node<'_, '_>, name: &str, value: Option<&str>) {
        if node.attribute(name) == value {
            return;
        }
        let attribute = value
            .map(|s| format!("{name}=\"{}\"", escape(s)))
            .unwrap_or_default();
        if let Some(old) = node.attribute_node(name) {
            self.edits.push((old.range(), attribute));
        } else {
            self.insert(
                node.range().start + 1 + tag(node).len(),
                format!(" {attribute}"),
            );
        }
    }

    pub(super) fn insert(&mut self, position: usize, xml: String) {
        self.edits.push((position..position, xml));
    }

    pub(super) fn remove(&mut self, node: Node<'_, '_>) {
        self.edits.push((node.range(), String::new()));
    }

    pub(super) fn append(&mut self, parent: Node<'_, '_>, xml: String) {
        let range = parent.range();
        let source = &parent.document().input_text()[range.clone()];
        if source.ends_with("/>") {
            self.empty
                .entry(range.end - 2)
                .or_insert_with(|| (tag(parent).to_owned(), String::new()))
                .1
                .push_str(&xml);
        } else if let Some(close) = source.rfind("</") {
            self.insert(range.start + close, xml);
        }
    }

    pub(super) fn apply(mut self, xml: &str) -> Result<String, ApiError> {
        for (start, (name, contents)) in self.empty {
            self.edits
                .push((start..start + 2, format!(">{contents}</{name}>")));
        }
        self.edits.sort_by_key(|(r, _)| (r.start, r.end));
        let mut output = String::with_capacity(xml.len());
        let mut position = 0;
        for (range, replacement) in self.edits {
            output.push_str(
                xml.get(position..range.start)
                    .ok_or_else(|| invalid("Overlapping process edits"))?,
            );
            output.push_str(&replacement);
            position = range.end;
        }
        output.push_str(&xml[position..]);
        if output.len() > 2_000_000 {
            return Err(invalid(
                "The process XML exceeds the size limit or contains forbidden entities",
            ));
        }
        Ok(output)
    }
}
