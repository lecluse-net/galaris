#[test]
fn document_hybrid_keeps_weak_matches_and_lexical_evidence() {
    let search = |lexical| PassageSearch {
        quotes: (0..4).map(serde_json::Value::from).collect(),
        lexical,
    };
    let mut vectors = vec![
        vec![1.0, 0.0],
        vec![-1.0, 0.0],
        vec![0.0, 1.0],
        vec![0.0, 1.0],
        vec![1.0, 3.0],
    ];
    let hits = |lexical, limit| search(lexical).hybrid(&vectors, limit).unwrap();
    assert_eq!(hits(vec![], 4), [3, 2, 1, 0]);
    assert_eq!(hits(vec![1], 1), [1]);
    assert_eq!(hits(vec![0], 1), [0]);

    vectors[4] = vec![0.0, 1.0];
    assert_eq!(search(vec![3, 1]).hybrid(&vectors, 2).unwrap(), [3, 1]);
    assert!(search(vec![]).hybrid(&vectors[..4], 4).is_none());
    vectors[1] = vec![f64::NAN, 1.0];
    assert!(search(vec![]).hybrid(&vectors, 4).is_none());
    vectors[1] = vec![1.0];
    assert!(search(vec![]).hybrid(&vectors, 4).is_none());
}

#[test]
fn document_passages_keep_utf8_citations_and_do_not_admit_a_single_entity() {
    let text = format!(
        "{}\n{}\nRenée boréale 8731",
        "Renée 234. ".repeat(600),
        "星".repeat(1550)
    );
    let evidence = |query: &str| {
        prepare(
            text.clone(),
            query.to_owned(),
            "notes.txt".into(),
            1200,
            Some(500),
            300,
        )
        .ok()
        .unwrap()
        .render(None)
        .ok()
        .unwrap()
    };
    let (answer, coverage) = evidence("renee boreale");
    assert_eq!(coverage.passages, Some(1));
    assert!(answer.contains("Renée boréale 8731") && !answer.contains("234"));
    assert!(answer.len() <= (1200 - 500) * 3 - 300);
    let (start, end) = answer
        .split_once("chars ")
        .unwrap()
        .1
        .split_once(']')
        .unwrap()
        .0
        .split_once(':')
        .unwrap();
    let start: usize = start.parse().unwrap();
    let end: usize = end.parse().unwrap();
    let cited: String = text.chars().skip(start).take(end - start).collect();
    assert!(answer.contains(&cited));
    let (missing, coverage) = evidence("renee inconnue");
    assert_eq!(coverage.passages, Some(0));
    assert!(missing.contains("Absence is not proven.") && !missing.contains("8731"));

    let (_, mut cached) = file_passages(&text, "234", None, 1);
    let (hits, replacement) = file_passages(&text, "renee boreale", cached.clone(), 1);
    assert!(replacement.is_none());
    assert_eq!(hits.len(), 1);
    let start = hits[0]["start"].as_u64().unwrap() as usize;
    let end = hits[0]["end"].as_u64().unwrap() as usize;
    let quoted: String = text.chars().skip(start).take(end - start).collect();
    assert!(quoted.contains("Renée boréale 8731"));
    assert_eq!(hits[0]["text"], quoted);
    cached.as_mut().unwrap()["passages"]
        .as_array_mut()
        .unwrap()
        .pop();
    let (recovered, rebuilt) = file_passages(&text, "renee boreale", cached, 1);
    assert!(rebuilt.is_some());
    assert_eq!(hits, recovered);
}
