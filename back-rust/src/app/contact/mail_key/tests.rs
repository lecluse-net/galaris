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
fn email_comparison_and_form_syntax_match_the_python_reference_vectors() {
    let reference: Reference = serde_json::from_str(include_str!("python-reference.json")).unwrap();
    for case in reference.cases {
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
