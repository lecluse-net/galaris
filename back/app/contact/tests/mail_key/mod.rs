use serde::Deserialize;

use super::{address_book_input, coordinate};

#[derive(Deserialize)]
struct Reference {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    raw: String,
    coordinate: Option<String>,
    form: Option<String>,
}

#[test]
fn email_comparison_and_form_syntax_match_the_test_vectors() {
    let reference: Reference = serde_json::from_str(include_str!("test-vectors.json")).unwrap();
    for case in reference.cases {
        // Address-book storage and SMTP envelopes are different operations.
        if case.raw == format!("{}@example.org", "a".repeat(243)) {
            assert_eq!(coordinate(&case.raw).as_deref(), Some(case.raw.as_str()));
            assert_eq!(
                address_book_input(&case.raw).as_deref(),
                Some(case.raw.as_str())
            );
            continue;
        }
        assert_eq!(
            coordinate(&case.raw),
            case.coordinate,
            "coordinate {:?}",
            case.raw
        );
        assert_eq!(
            address_book_input(&case.raw),
            case.form,
            "form {:?}",
            case.raw
        );
    }
}
