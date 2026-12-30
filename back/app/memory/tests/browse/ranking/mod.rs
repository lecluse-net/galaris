use super::*;

fn item(n: u128, title: &str, body: &str) -> Candidate {
    Candidate {
        id: Uuid::from_u128(n),
        context_bonus: 0.0,
        title: title.into(),
        content_hash: body.into(),
        lexical_score: Some(1.0),
        lexical_excerpt: Some(body.into()),
        distance: None,
        passage: None,
        embedding: None,
    }
}

#[test]
fn exact_references_survive_deduplication_and_vector_matches_without_words_survive_ranking() {
    let uri = format!("voir memory://{}", Uuid::from_u128(1));
    let mut vector = item(4, "Annexe", "");
    vector.lexical_score = None;
    vector.lexical_excerpt = None;
    vector.passage = Some("Autre texte".into());
    vector.distance = Some(1.7);
    let selected = rank(
        &uri,
        vec![
            item(3, "démo", "édition"),
            item(1, "DÉMO", "édition"),
            item(2, "démo", "autre édition"),
            vector,
        ],
        1.0,
        1.0,
        0.1,
        500,
    );
    assert_eq!(selected[0].0, Uuid::from_u128(1));
    assert_eq!(selected.len(), 3);
    assert!(selected.contains(&(Uuid::from_u128(4), 0.0)));
}

#[test]
fn weights_break_ties_and_exact_title_beats_similarity() {
    let pool = || {
        let mut semantic = item(2, "archive", "note");
        semantic.lexical_score = Some(0.0);
        semantic.distance = Some(0.1);
        semantic.passage = Some("note".into());
        vec![item(1, "carnet", "note"), semantic]
    };
    let by_text = rank("cible", pool(), 0.0, 1.0, 0.0, 2);
    let by_vector = rank("cible", pool(), 1.0, 0.0, 0.0, 2);
    assert_eq!(by_text[0].0, Uuid::from_u128(1));
    assert_eq!(by_vector[0].0, Uuid::from_u128(2));
    assert!((by_vector[0].1 - 0.27 / 1.33).abs() < 1e-10);
    assert_eq!(rank("CÂRNET", pool(), 1.0, 0.0, 0.0, 1)[0].0, Uuid::from_u128(1));
}

#[test]
fn identity_and_distinct_evidence_outrank_repeated_statements() {
    let selected = rank(
        "Lina Solis projet",
        vec![
            item(1, "Lina Solis", "projet +3"),
            item(3, "Rencontre", "Lina Solis projet +3"),
            item(4, "Profil", "Lina Solis projet +3"),
            item(2, "Bilan", "Lina Solis projet -3"),
        ],
        0.5,
        0.5,
        0.0,
        4,
    );
    assert_eq!(
        selected.iter().map(|(id, _)| id.as_u128()).collect::<Vec<_>>(),
        [1, 4, 2, 3]
    );
}

#[test]
fn conservative_one_edit_matching_accepts_long_words_but_keeps_identifiers_exact() {
    let selected = rank(
        "réunion code784",
        vec![
            item(1, "archive", "reunnion code784"),
            item(2, "archive", "reunion code785"),
        ],
        1.0,
        1.0,
        0.0,
        1,
    );
    assert_eq!(selected[0].0, Uuid::from_u128(1));
}
