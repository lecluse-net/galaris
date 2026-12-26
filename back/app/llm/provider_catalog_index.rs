//! Preserve personal ChatGPT accounts across both DbAdmin targets.

use crate::core::dbadmin::{
    schema_projection::SplitUniqueIndex,
    module_actions::{DefinitionKind, ModuleAction, Phase, Requirement},
};

const GLOBAL: &str = "uq_llm_provider_catalog_code";
const OWNER: &str = "uq_llm_provider_chatgpt_owner";
#[cfg(test)]
const LEGACY: &str = "(catalog_code) WHERE (deleted_at IS NULL)";
// Preview and expansion run before the data rename. Enforce one account
// per owner across both spellings while the old rows are still present.
const GLOBAL_TARGET: &str =
    "(catalog_code) WHERE ((deleted_at IS NULL) AND ((catalog_code)::text <> 'openai-codex'::text) AND ((catalog_code)::text <> 'openai-chatgpt'::text))";
const OWNER_TARGET: &str =
    "(user_id) WHERE ((deleted_at IS NULL) AND (((catalog_code)::text = 'openai-codex'::text) OR ((catalog_code)::text = 'openai-chatgpt'::text)))";
const UNEXPECTED: &str = "Unrecognized definition of the legacy LLM provider catalogue index";

pub(super) const PERSONAL_INDEXES: SplitUniqueIndex = SplitUniqueIndex {
    table: "llm_providers",
    original: GLOBAL,
    additional: OWNER,
    replacement: GLOBAL_TARGET,
    complement: OWNER_TARGET,
    unexpected: UNEXPECTED,
};

pub(super) const PERSONAL_CHATGPT_UNIQUENESS: ModuleAction = ModuleAction {
    key: "app.llm.coexist_provider_catalog_index",
    phase: Phase::BeforeExpand,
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
                && matches!(change.object_name, GLOBAL | OWNER)
                && change.live_definition.is_some()
                && change.target_definition.is_some()
        })
    },
    apply: |db, _| Box::pin(async move { PERSONAL_INDEXES.apply(db).await.map(|_| ()) }),
    postcondition: |db, _| Box::pin(PERSONAL_INDEXES.complete(db)),
};

pub(super) const RENAME_CHATGPT: ModuleAction = ModuleAction {
    key: "app.llm.rename_chatgpt_provider",
    phase: Phase::AfterExpand,
    required: true,
    contractions: &[],
    requires_schema: &[
        Requirement { table: "llm_providers", column: Some("catalog_code") },
        Requirement { table: "llm_providers", column: Some("provider_type") },
    ],
    predicate: |_| true,
    apply: |db, _| Box::pin(async move {
        sqlx::query(
            "UPDATE public.llm_providers SET catalog_code='openai-chatgpt',
                provider_type=CASE WHEN provider_type='openai_codex' THEN 'openai_chatgpt' ELSE provider_type END
             WHERE catalog_code='openai-codex'",
        ).execute(db).await?;
        Ok(())
    }),
    postcondition: |db, _| Box::pin(async move {
        Ok(sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT FROM public.llm_providers WHERE catalog_code='openai-codex')",
        ).fetch_one(db).await?)
    }),
};

#[cfg(test)]
mod tests {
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
}
