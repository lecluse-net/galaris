//! Portable source conversions for a validated revision, preserving node order.
use super::{BTreeMap, Map, Node, INVALID};
use serde_json::{Value,json};
use std::io::{Cursor, Write};
use uuid::Uuid;
use zip::{ZipWriter, write::SimpleFileOptions, CompressionMethod};

type Branches<'a> = BTreeMap<&'a str, Vec<&'a Node>>;
pub(in crate::app::document) type Export = (Vec<u8>, &'static str, &'static str);

fn portable(link: &str) -> bool {
    link.trim() == link && !link.chars().any(|c| c < ' ') && (link.starts_with('#')
        || ["https://", "http://", "mailto:"].iter().any(|scheme|
            link.get(..scheme.len()).is_some_and(|s| s.eq_ignore_ascii_case(scheme))))
}

fn topic(node: &Node) -> Value {
    let mut value = json!({"id":node.id,"class":"topic","title":node.title});
    if !node.note.is_empty() {
        value["notes"] = json!({"plain":{"content":node.note}});
    }
    if portable(&node.link) {
        value["href"] = Value::String(node.link.clone());
    }
    value
}

fn xmind(root: &Node, tree: &Branches<'_>) -> Result<Export, &'static str> {
    // Emit nested topics directly. A deeply nested map must not recurse
    // through serialization or through the destructor of a nested JSON tree.
    enum Event<'a> {
        Node(&'a Node),
        Literal(&'static str),
    }
    let mut bytes = vec![b'['];
    let sheet =
        json!({"id":Uuid::new_v4().simple().to_string(),"class":"sheet","title":root.title});
    serde_json::to_writer(&mut bytes, &sheet).map_err(|_| INVALID)?;
    bytes.pop();
    bytes.extend_from_slice(br#","rootTopic":"#);
    let mut events = vec![Event::Literal("}]"), Event::Node(root)];
    while let Some(event) = events.pop() {
        match event {
            Event::Literal(text) => bytes.extend_from_slice(text.as_bytes()),
            Event::Node(node) => {
                serde_json::to_writer(&mut bytes, &topic(node)).map_err(|_| INVALID)?;
                if let Some(children) = tree.get(node.id.as_str()) {
                    bytes.pop();
                    bytes.extend_from_slice(br#","children":{"attached":["#);
                    events.push(Event::Literal("]}}"));
                    for (i, child) in children.iter().enumerate().rev() {
                        events.push(Event::Node(child));
                        if i > 0 {
                            events.push(Event::Literal(","));
                        }
                    }
                }
            }
        }
    }
    let mut archive = ZipWriter::new(Cursor::new(Vec::new())).set_auto_large_file();
    for (path,content) in [
        ("content.json",bytes.as_slice()),
        ("metadata.json",br#"{"creator":{"name":"Galaris"}}"#.as_slice()),
        ("manifest.json",br#"{"file-entries":{"content.json":{},"metadata.json":{}}}"#.as_slice()),
    ] {
        archive.start_file(path,SimpleFileOptions::default().compression_method(CompressionMethod::Deflated))
            .map_err(|_| INVALID)?;
        archive.write_all(content).map_err(|_| INVALID)?;
    }
    Ok((archive.finish().map_err(|_| INVALID)?.into_inner(), "application/vnd.xmind.workbook", ".xmind"))
}

fn xml(value: &str) -> String {
    value.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;")
        .replace('"',"&quot;").replace('\t',"&#9;").replace('\n',"&#10;").replace('\r',"&#13;")
}

fn branch(node: &Node, tree: &Branches<'_>, opml: bool, output: &mut String) {
    let mut pending = vec![(node, false)];
    while let Some((node, end)) = pending.pop() {
    if end {
        output.push_str(if opml { "</outline>" } else { "</node>" });
        continue;
    }
    let title = xml(&node.title);
    if opml {
        output.push_str(&format!(r#"<outline text="{title}""#));
        if !node.note.is_empty() {
            output.push_str(&format!(r#" ns0:_note="{}""#,xml(&node.note)));
        }
    } else {
        output.push_str(&format!(r#"<node TEXT="{title}" ID="{}""#,node.id));
    }
    if portable(&node.link) {
        let attr = if opml { "htmlUrl" } else { "LINK" };
        output.push_str(&format!(r#" {attr}="{}""#,xml(&node.link)));
    }
    output.push('>');
    if !opml && !node.note.is_empty() {
        output.push_str(r#"<richcontent TYPE="NOTE"><html><body>"#);
        for line in node.note.split('\n') {
            output.push_str(&format!("<p>{}</p>",xml(line)));
        }
        output.push_str("</body></html></richcontent>");
    }
    pending.push((node,true));
    if let Some(children) = tree.get(node.id.as_str()) {
        pending.extend(children.iter().rev().map(|&child| (child, false)));
    }
    }
}

pub(in crate::app::document) fn convert(bytes: &[u8], target: &str) -> Result<Export,&'static str> {
    let map: Map = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let root = super::validate(&map)?[0];
    let mut tree = Branches::new();
    for node in &map.nodes {
        if let Some(parent) = node.parent.as_deref() {
            tree.entry(parent).or_default().push(node);
        }
    }
    if target == "xmind" {
        return xmind(root,&tree);
    }
    if !matches!(target,"freeplane" | "freemind" | "opml") {
        return Err("Unsupported mind map export format");
    }
    for node in &map.nodes {
        for value in [&node.title,&node.note,&node.link] {
            if value.chars().any(|c| (c < ' ' && !matches!(c,'\n'|'\r'|'\t')) || matches!(c,'\u{fffe}'|'\u{ffff}')) {
                return Err("This mind map contains characters that XML cannot represent");
            }
        }
    }
    let opml = target == "opml";
    let mut output = String::from("<?xml version='1.0' encoding='utf-8'?>\n");
    if opml {
        output.push_str(r#"<opml xmlns:ns0="https://galaris.org/ns/mindmap" version="2.0"><head><title>"#);
        output.push_str(&xml(&root.title));
        output.push_str("</title></head><body>");
    } else {
        let version = if target=="freeplane" { "freeplane 1.9.13" } else { "1.0.1" };
        output.push_str(&format!(r#"<map version="{version}">"#));
    }
    branch(root,&tree,opml,&mut output);
    if opml {
        output.push_str("</body></opml>");
        Ok((output.into_bytes(),"application/x-opml+xml",".opml"))
    } else {
        output.push_str("</map>");
        Ok((output.into_bytes(),"application/x-freemind",".mm"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn portable_maps_keep_branch_order_and_drop_nonportable_links() {
        let map = r##"{"version":1,"nodes":[
            {"id":"child","parent":"root","title":"A & B","note":"one\ntwo","link":"file:///private"},
            {"id":"root","parent":null,"title":"Root","link":"https://example.test/"},
            {"id":"sibling","parent":"root","title":"Second","link":"#child"}
        ]}"##;
        for target in ["opml","freeplane","freemind"] {
            let (bytes,_,_) = convert(map.as_bytes(),target).unwrap();
            let rendered = String::from_utf8(bytes).unwrap();
            let doc = roxmltree::Document::parse(&rendered).unwrap();
            let title = if target=="opml" { "text" } else { "TEXT" };
            let titles: Vec<_> = doc.descendants().filter_map(|node| node.attribute(title)).collect();
            assert_eq!(titles,["Root","A & B","Second"]);
            assert!(!rendered.contains("file:///private"));
            assert!(rendered.contains("https://example.test/") && rendered.contains("#child"));
        }
        let (bytes,_,_) = convert(map.as_bytes(),"xmind").unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut source = String::new();
        archive.by_name("content.json").unwrap().read_to_string(&mut source).unwrap();
        let value: Value = serde_json::from_str(&source).unwrap();
        let first = &value[0]["rootTopic"]["children"]["attached"][0];
        assert_eq!(first["notes"]["plain"]["content"],"one\ntwo");
        assert!(first["href"].is_null());
        assert_eq!(value[0]["rootTopic"]["href"],"https://example.test/");
    }
}
