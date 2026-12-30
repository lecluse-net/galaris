#[test]
fn event_launch_pdf_excerpts_preserve_page_numbers_and_skip_empty_scans() {
    let pages = vec!["Preface. Preface.".into(), String::new(), "Water conservation. Water irrigation. Irrigation conserves water.".into()];
    let Prepared::Write(summary) = analyze(pages, false) else { panic!("missing summary") };
    assert_eq!(summary["pages"], 3);
    assert_eq!(summary["excerpts"], json!([
        {"page":3,"text":"Water conservation."},
        {"page":3,"text":"Water irrigation."},
        {"page":3,"text":"Irrigation conserves water."}
    ]));
    assert!(matches!(analyze(vec!["   ".into()], false), Prepared::Skip("no_text")));
}

#[test]
fn pdf_analysis_ranks_the_whole_document() {
    let repeated = "a".repeat(80);
    let mut pages = (0..4100)
        .map(|i| format!("Section {i}."))
        .collect::<Vec<_>>();
    pages.push(format!(
        "{} {repeated}. {repeated} end. {repeated} final.",
        " ".repeat(500)
    ));
    let Prepared::Write(tags) = analyze(pages, true) else {
        panic!("missing keywords")
    };
    assert!(
        tags["keywords"]
            .as_array()
            .unwrap()
            .contains(&json!(repeated))
    );
}
