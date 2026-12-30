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
