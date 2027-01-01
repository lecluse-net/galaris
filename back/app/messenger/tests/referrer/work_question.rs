use super::*;

#[test]
fn ask_question_text_choices_use_the_same_identifiers_as_buttons() {
    let choices = json!([{"id":"1","label":"Paris"},{"id":"2","label":"Lyon"}]);
    assert_eq!(render("City?", &choices), "City?\n1. Paris\n2. Lyon");
    assert_eq!(questions::option_id(&choices, " 2 ").as_deref(), Some("2"));
    assert_eq!(
        questions::option_id(&choices, "Paris").as_deref(),
        Some("1")
    );
    assert_eq!(questions::option_id(&choices, "maybe"), None);
    assert_eq!(render("Document?", &json!([])), "Document?");
}
