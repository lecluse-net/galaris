use super::parse;

#[test]
fn locations_require_an_assertion_about_the_requested_object() {
    let filters = parse("Où range-t-on les filtres ?").unwrap();
    assert!(filters.supports("", "Rangez les filtres sous la paillasse."));
    assert!(filters.supports("Filtres", "Emplacement : tiroir 42."));
    assert!(!filters.supports("Filtres à air", "Emplacement : tiroir 42."));
    for text in [
        "Les filtres sont prêts, les lentilles sont dans la réserve.",
        "Si les filtres sont dans la réserve, prévenir le responsable.",
        "Les filtres ne sont plus rangés dans le bac.",
        "Les filtres sont dans la caisse ?",
    ] {
        assert!(!filters.supports("", text), "{text}");
    }
    let backups = parse("Where should we keep the backups?").unwrap();
    assert!(backups.supports("", "Keep the backups in /vault/v3.1/dump.tar.gz."));
    assert!(!backups.supports("", "The backups are no longer in the vault."));
}

#[test]
fn source_language_and_topic_must_match_the_same_passage() {
    let query = parse("Find the English note on calibration.").unwrap();
    assert!(query.supports("", "La porte est close. The calibration kits are ready."));
    assert!(!query.supports(
        "",
        "The door is closed. Les kits de calibration sont prêts."
    ));
    assert!(query.supports("Calibration", "The value is 35."));
    assert!(!query.supports("Calibration history", "The value is 35."));
    let lookup =
        parse("Where are the nitrates stored according to the French report?").unwrap();
    assert!(lookup.supports("", "Les nitrates sont rangés dans le bac."));
    assert!(!lookup.supports("", "Les nitrates sont prêts. The nitrates are in the bin."));
}

#[test]
fn alternatives_translation_and_writing_do_not_request_source_evidence() {
    for query in [
        "Où sont rangés les filtres ou les archives ?",
        "Find the English note or the test report about calibration.",
        "Translate the note on calibration into French.",
        "Write an English note about calibration.",
        "Find the report on the French note-taking method.",
        "Réponds en anglais avec les informations de calibration.",
    ] {
        assert!(parse(query).is_none(), "{query}");
    }
}
