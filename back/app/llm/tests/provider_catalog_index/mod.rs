use super::*;

#[test]
fn index_comparison_checks_the_table_columns_and_predicate() {
    let legacy = format!("CREATE UNIQUE INDEX {GLOBAL} ON public.llm_providers USING btree {LEGACY}");
    assert!(PERSONAL_INDEXES.matches_definition(&legacy, GLOBAL, LEGACY));
    assert!(!PERSONAL_INDEXES.matches_definition(&legacy, GLOBAL, GLOBAL_TARGET));
    assert!(!PERSONAL_INDEXES.matches_definition(&legacy.replace("(catalog_code)", "(name)"), GLOBAL, LEGACY));
    assert!(!PERSONAL_INDEXES.matches_definition(&legacy.replace("llm_providers", "other_table"), GLOBAL, LEGACY));
    assert!(!PERSONAL_INDEXES.matches_definition(&legacy.replace("WHERE", "INCLUDE (name) WHERE"), GLOBAL, LEGACY));
}
