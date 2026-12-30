#[test]
fn all_passages_share_even_long_heading_paths() {
    let title = "h".repeat(8193);
    let html = format!("<h1>{title}</h1>{}", "<h2>Next</h2>".repeat(4097));
    let chunks = split(&html).unwrap();
    assert_eq!(chunks.len(), 4098);
    assert_eq!(chunks[4097].path[0].as_ref(), title);
    assert!(Arc::ptr_eq(&chunks[0].path[0], &chunks[4097].path[0]));
}

#[test]
fn paragraph_offsets_survive_empty_blocks_and_long_windows() {
    let text = format!(
        "<p>Alpha</p><p></p><p>Beta</p><p>{}</p><p>Delta</p>",
        "word ".repeat(361)
    );
    let chunks = split(&text).unwrap();
    assert_eq!(chunks[0].text, "Alpha\nBeta");
    assert_eq!(
        chunks.iter().map(|c| (c.start, c.end)).collect::<Vec<_>>(),
        [(0, 3), (3, 4), (3, 4), (4, 5)]
    );
    assert_eq!(chunks[1].text.split_whitespace().count(), 360);
    assert_eq!(chunks[2].text.split_whitespace().count(), 61);
}

#[test]
fn rich_projection_keeps_headings_and_table_rows() {
    let chunks =
        split("<h1>A &amp; B</h1><p>Texte <strong>visible</strong></p><h2>Suite</h2><p>Fin</p><h1>C</h1>")
            .unwrap();
    assert_eq!(chunks[0].text, "A & B\nTexte visible");
    assert_eq!(chunks[1].path.iter().map(AsRef::as_ref).collect::<Vec<&str>>(), ["A & B", "Suite"]);
    assert_eq!(chunks[2].path.iter().map(AsRef::as_ref).collect::<Vec<&str>>(), ["C"]);
    let table = format!("Rubrique\n{}\n{}", "word ".repeat(201), "other ".repeat(201));
    let rows = table_rows(&table, true);
    assert_eq!(rows.len(), 2);
    assert!(rows[1].starts_with("Rubrique\nother "));
    let plain = plain("Un\ncontact   synthétique", "Contact");
    assert_eq!(plain[0].text, "Un contact synthétique");
}
