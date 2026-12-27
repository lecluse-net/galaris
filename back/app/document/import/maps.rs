//! Import the portable tree into the native version-one contract. Validation
//! and search use the same traversal as export and summary generation.
use super::*;
use roxmltree::Node;
use serde_json::json;
use std::collections::HashSet;

fn bad() -> ApiError {
    invalid("Invalid mind map.")
}

#[derive(Default)]
struct Tree {
    nodes: Vec<Value>,
    ids: HashSet<String>,
}

impl Tree {
    fn add(
        &mut self,
        parent: Option<&str>,
        key: &str,
        title: &str,
        note: &str,
        link: &str,
    ) -> Result<String, ApiError> {
        let id = if key.is_empty()
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || self.ids.contains(key)
        {
            Uuid::new_v4().simple().to_string()
        } else {
            key.to_owned()
        };
        self.ids.insert(id.clone());
        self.nodes
            .push(json!({"id":id,"parent":parent,"title":title,"note":note,"link":link}));
        Ok(id)
    }

    fn xml(
        &mut self,
        node: Node<'_, '_>,
        parent: Option<&str>,
    ) -> Result<(), ApiError> {
        let mut pending = vec![(node, parent.map(str::to_owned))];
        while let Some((node, parent)) = pending.pop() {
        let parent = parent.as_deref();
        let id = if node.has_tag_name("node") {
            let rich = |kind: &str| -> Result<String, ApiError> {
                let mut out = String::new();
                if let Some(content) = node
                    .children()
                    .find(|n| n.has_tag_name("richcontent") && n.attribute("TYPE") == Some(kind))
                {
                    rich_text(content, &mut out);
                }
                Ok(out.trim().to_owned())
            };
            let title = match node.attribute("TEXT") {
                Some(v) if !v.is_empty() => v.to_owned(),
                _ => rich("NODE")?,
            };
            let note = [rich("DETAILS")?, rich("NOTE")?]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            self.add(
                parent,
                node.attribute("ID").unwrap_or_default(),
                &title,
                &note,
                node.attribute("LINK").unwrap_or_default(),
            )?
        } else {
            let link = ["htmlUrl", "url", "xmlUrl"]
                .into_iter()
                .find_map(|k| node.attribute(k))
                .unwrap_or_default();
            let note = node
                .attribute(("https://galaris.org/ns/mindmap", "_note"))
                .or_else(|| node.attribute("_note"))
                .unwrap_or_default();
            self.add(
                parent,
                "",
                node.attribute("text").unwrap_or_default(),
                note,
                link,
            )?
        };
        pending.extend(node.children().rev()
            .filter(|child| child.has_tag_name(node.tag_name().name()))
            .map(|child| (child, Some(id.clone()))));
        }
        Ok(())
    }

    fn topic(&mut self, root: &RawValue, parent: Option<&str>) -> Result<(), ApiError> {
        let mut pending = vec![(root, parent.map(str::to_owned))];
        while let Some((source, parent)) = pending.pop() {
            let topic: Topic<'_> = serde_json::from_str(source.get()).map_err(|_| bad())?;
            let id = self.add(
                parent.as_deref(),
                topic.id.as_deref().unwrap_or_default(),
                topic.title.as_deref().unwrap_or_default(),
                topic.notes["plain"]["content"].as_str().unwrap_or_default(),
                topic.href.as_deref().unwrap_or_default(),
            )?;
            if let Some(children) = topic.children {
                pending.extend(
                    children
                        .attached
                        .into_iter()
                        .chain(children.detached)
                        .rev()
                        .map(|child| (child, Some(id.clone()))),
                );
            }
        }
        Ok(())
    }
}

use serde_json::value::RawValue;

#[derive(serde::Deserialize)]
struct Sheet<'a> {
    #[serde(borrow, rename = "rootTopic")]
    root: &'a RawValue,
}

#[derive(serde::Deserialize)]
struct Topic<'a> {
    id: Option<String>,
    title: Option<String>,
    href: Option<String>,
    #[serde(default)]
    notes: Value,
    #[serde(borrow)]
    children: Option<Branches<'a>>,
}

#[derive(serde::Deserialize)]
struct Branches<'a> {
    #[serde(borrow, default)]
    attached: Vec<&'a RawValue>,
    #[serde(borrow, default)]
    detached: Vec<&'a RawValue>,
}

fn rich_text(node: Node<'_, '_>, out: &mut String) {
    let mut pending = vec![(node, false)];
    while let Some((node, end)) = pending.pop() {
        if end {
            out.push('\n');
            continue;
        }
        if node.is_text() {
            out.push_str(node.text().unwrap_or_default());
            continue;
        }
        let tag = node.tag_name().name();
        if matches!(tag, "script" | "style" | "head") {
            continue;
        }
        if matches!(tag, "p" | "div" | "li" | "br") {
            pending.push((node, true));
        }
        pending.extend(node.children().rev().map(|child| (child, false)));
    }
}

pub(super) fn import(file: &Upload, format: &str, limit: usize) -> Result<String, ApiError> {
    let mut tree = Tree::default();
    let stem = std::path::Path::new(&file.name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if format == "xmind" {
        let bytes =
            super::convert::zip_part(&file.bytes, "content.json", limit)?;
        let sheets: Vec<Sheet<'_>> = serde_json::from_slice(&bytes).map_err(|_| bad())?;
        if sheets.is_empty() {
            return Err(bad());
        }
        let root = if sheets.len() > 1 {
            Some(tree.add(None, "", stem, "", "")?)
        } else {
            None
        };
        for sheet in sheets {
            tree.topic(sheet.root, root.as_deref())?;
        }
    } else {
        let text = std::str::from_utf8(&file.bytes).map_err(|_| bad())?;
        let text = if format == "mm" && text.contains("&nbsp;") {
            // Legacy Freeplane writes HTML entities outside literal XML regions.
            let re =
                regex::Regex::new(r"(?s)<!--.*?-->|<!\[CDATA\[.*?\]\]>|<\?.*?\?>|&nbsp;").unwrap();
            re.replace_all(text, |m: &regex::Captures<'_>| {
                if &m[0] == "&nbsp;" {
                    "&#160;".to_owned()
                } else {
                    m[0].to_owned()
                }
            })
        } else {
            std::borrow::Cow::Borrowed(text)
        };
        let doc = roxmltree::Document::parse(&text).map_err(|_| bad())?;
        let root = doc.root_element();
        if format == "mm" && root.has_tag_name("map") {
            let mut nodes = root.children().filter(|n| n.has_tag_name("node"));
            tree.xml(nodes.next().ok_or_else(bad)?, None)?;
            if nodes.next().is_some() {
                return Err(bad());
            }
        } else if format == "opml" && root.has_tag_name("opml") {
            let body = root
                .children()
                .find(|n| n.has_tag_name("body"))
                .ok_or_else(bad)?;
            let nodes = || body.children().filter(|n| n.has_tag_name("outline"));
            let parent = if nodes().take(2).count() > 1 {
                let title = root
                    .children()
                    .find(|n| n.has_tag_name("head"))
                    .and_then(|h| h.children().find(|n| n.has_tag_name("title")))
                    .and_then(|n| n.text())
                    .unwrap_or(stem);
                Some(tree.add(None, "", title, "", "")?)
            } else {
                None
            };
            for node in nodes() {
                tree.xml(node, parent.as_deref())?;
            }
        } else {
            return Err(bad());
        }
    }
    Ok(json!({"version":1,"nodes":tree.nodes}).to_string())
}
