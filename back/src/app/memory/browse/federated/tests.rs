use super::*;
use serde_json::json;

fn item(uri: &str, title: &str, excerpt: &str) -> Value {
    json!({"uri":uri,"title":title,"excerpt":excerpt,"node_kind":"memory","contact_match":false})
}

#[test]
fn combined_evidence_beats_contact_and_document_type_alone() {
    for (kind, subject, property) in [
        ("facture", "linogravure", "acompte"),
        ("invoice", "shipyard", "deposit"),
        ("devis", "jardinières", "arrosage"),
        ("quote", "greenhouse", "ventilation"),
    ] {
        let mut distractor = item("contact", kind, property);
        distractor["contact_match"] = json!(true);
        let mut source = item("document", subject, &format!("{kind} — {property}"));
        source["node_kind"] = json!("document");
        let page = rank(
            &json!({"query":format!("{kind} {subject} {property}"),"limit":1}),
            vec![item("note", "Suivi", &format!("{subject} {property}"))],
            vec![distractor, source.clone()],
        );
        assert_eq!(page, vec![source]);
    }
}

#[test]
fn requested_detail_beats_a_title_without_an_answer() {
    let input = json!({"query":"Quel est le code d’entrée de Maison Aurore ?","limit":3});
    let answer = item(
        "answer",
        "Accueil",
        "Maison Aurore: use the keypad at reception.",
    );
    let mention = item("mention", "Maison Aurore", "La cantine est fermée.");
    let other = item(
        "other",
        "Maison Érable",
        "Son code d’entrée est disponible sur place.",
    );
    for (memory, indexed) in [
        (vec![answer.clone()], vec![mention.clone(), other.clone()]),
        (vec![mention, other], vec![answer.clone()]),
    ] {
        let page = rank(&input, memory, indexed);
        assert_eq!(page.len(), 3);
        assert_eq!(page[0], answer);
    }
}

#[test]
fn reference_questions_filter_memory_but_keep_the_original_source() {
    let query = "When is invoice AXP-123 due?";
    let question = reference_question(query).unwrap();
    for invalid in [
        "AXP-1234",
        "/AXP-123",
        "AXP-123.9",
        "PX-AXP-123",
        "AXP-123/x",
    ] {
        assert!(!question.matches_reference(invalid), "{invalid}");
    }
    assert!(question.has_evidence("Trace", &["AXP-123.", "À régler avant vendredi"]));
    assert!(!question.has_evidence("AXP-123", &["Total : 20"]));
    assert!(reference_question("AXP-123 OR deadline").is_none());
    let note = item("note", "Invoice AXP-123", "Échéance vendredi.");
    let mut source = item("document", "Facture AXP-123", "Vendredi");
    source["node_kind"] = json!("attachment");
    let page = rank(
        &json!({"query":query,"limit":5}),
        vec![
            item("mention", "Invoice AXP-123", "Total : 20"),
            note.clone(),
        ],
        vec![source.clone()],
    );
    assert_eq!(page, vec![source, note]);
    assert!(
        rank(
            &json!({"query":"Combien dois-je payer pour AXP-123 ?","limit":5}),
            vec![item("other", "AXP-124", "Montant : 10")],
            vec![]
        )
        .is_empty()
    );
}

#[test]
fn source_duplicates_and_later_windows_preserve_the_first_page() {
    let mut memory = (0..16)
        .map(|id| item(&format!("m{id}"), "Note", ""))
        .collect::<Vec<_>>();
    let original = item("m0", "Note", "indexed");
    memory.push(item("late", "orchid", ""));
    memory.push(item("m0", "orchid", "duplicate"));
    let first = rank(
        &json!({"query":"orchid","limit":2}),
        memory.clone(),
        vec![original.clone()],
    );
    assert_eq!(first, vec![original.clone(), memory[1].clone()]);
    let full = rank(
        &json!({"query":"orchid","limit":50}),
        memory,
        vec![original],
    );
    assert_eq!(full.len(), 17);
    assert_eq!(full[..2], first);
    assert_eq!(full[16]["uri"], "late");
}

#[test]
fn date_windows_filter_before_limiting_and_keep_contact_precedence() {
    let input = json!({"query":"reports written in 2024","limit":2});
    let mut old = item("old", "Report", "");
    old["chronology"] = json!({"source_date":"2024-01-02"});
    old["contact_match"] = json!(true);
    let recent = item("new", "2024-12-30 Report", "");
    let excluded = item("outside", "2025-01-01 Report", "");
    let page = rank(&input, vec![recent.clone(), excluded], vec![old.clone()]);
    assert_eq!(page, vec![old, recent]);
    let input = json!({"query":"reports for 2024","limit":1});
    let annual = item("annual", "Annual Report 2024 — written on 2025-02-01", "");
    assert_eq!(rank(&input, vec![annual.clone()], vec![]), vec![annual]);
}

#[test]
fn no_index_or_question_keeps_recall_order_and_target_disables_date_parsing() {
    let original = vec![
        item("first", "Report", ""),
        item("second", "reports written in 2024", ""),
    ];
    let input =
        json!({"query":"reports written in 2024","target_at":"2020-01-01T00:00:00Z","limit":2});
    assert_eq!(rank(&input, original.clone(), vec![]), original);
}
