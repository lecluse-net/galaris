use super::*;
#[test]
fn contradictory_facts_require_substantial_lexical_overlap() {
    assert_eq!(
        contradiction(
            " the project uses fresh water ",
            " the project does not use fresh water "
        )
        .unwrap()
        .0,
        "opposite_negation"
    );
    assert_eq!(
        contradiction(
            " projet dédié aux jardins ",
            " désormais projet dédié aux jardins "
        )
        .unwrap()
        .0,
        "explicit_marker:désormais"
    );
    assert!(contradiction(" project near bridge ", " correction tropical plants ").is_none());
}
