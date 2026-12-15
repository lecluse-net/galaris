//! Preserve personal ChatGPT accounts across both DbAdmin targets.

use crate::core::dbadmin::{
    schema_projection::SplitUniqueIndex,
    module_actions::{DefinitionKind, ModuleAction, Phase, Requirement},
};

const GLOBAL: &str = "uq_llm_provider_catalog_code";
const OWNER: &str = "uq_llm_provider_chatgpt_owner";
const LEGACY: &str = "(catalog_code) WHERE (deleted_at IS NULL)";
const GLOBAL_TARGET: &str =
    "(catalog_code) WHERE ((deleted_at IS NULL) AND ((catalog_code)::text <> 'openai-codex'::text))";
const OWNER_TARGET: &str =
    "(user_id) WHERE ((deleted_at IS NULL) AND ((catalog_code)::text = 'openai-codex'::text))";
const UNEXPECTED: &str = "Unrecognized definition of the legacy LLM provider catalogue index";

pub(super) const PERSONAL_INDEXES: SplitUniqueIndex = SplitUniqueIndex {
    table: "llm_providers",
    original: GLOBAL,
    additional: OWNER,
    legacy: LEGACY,
    replacement: GLOBAL_TARGET,
    complement: OWNER_TARGET,
    unexpected: UNEXPECTED,
};

pub(super) const PERSONAL_CODEX_UNIQUENESS: ModuleAction = ModuleAction {
    key: "app.llm.coexist_provider_catalog_index",
    phase: Phase::BeforeExpand,
    checksum: "coexist-personal-codex-provider-index-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[Requirement {
        table: "llm_providers",
        column: Some("catalog_code"),
    }],
    predicate: |delta| {
        delta.definitions().iter().any(|change| {
            change.kind == DefinitionKind::Index
                && change.table_name == "llm_providers"
                && change.object_name == GLOBAL
                && change.live_definition.is_some()
                && change.target_definition.is_some()
        })
    },
    apply: |db, _| Box::pin(async move { PERSONAL_INDEXES.apply(db).await.map(|_| ()) }),
    postcondition: |db, _| Box::pin(PERSONAL_INDEXES.complete(db)),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_original_partial_index_is_recognized_for_replacement() {
        let legacy = format!("CREATE UNIQUE INDEX {GLOBAL} ON public.llm_providers USING btree {LEGACY}");
        assert!(PERSONAL_INDEXES.matches_definition(&legacy, GLOBAL, LEGACY));
        assert!(!PERSONAL_INDEXES.matches_definition(&legacy, GLOBAL, GLOBAL_TARGET));
        assert!(!PERSONAL_INDEXES.matches_definition(&legacy.replace("(catalog_code)", "(name)"), GLOBAL, LEGACY));
        assert!(!PERSONAL_INDEXES.matches_definition(&legacy.replace("llm_providers", "other_table"), GLOBAL, LEGACY));
        assert!(!PERSONAL_INDEXES.matches_definition(&legacy.replace("WHERE", "INCLUDE (name) WHERE"), GLOBAL, LEGACY));
    }
}
