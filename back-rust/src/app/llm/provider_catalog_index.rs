//! Replace the historical global provider identity only for Python coexistence.

use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError,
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
    apply: |db, _| Box::pin(replace(db)),
    postcondition: |db, _| Box::pin(complete(db)),
};

async fn definition(db: &mut PgConnection, name: &str) -> Result<Option<String>, DbAdminError> {
    let row: Option<Option<String>> = sqlx::query_scalar(
        "SELECT CASE WHEN i.indrelid = to_regclass('public.llm_providers')
                     AND i.indisvalid AND i.indisready AND i.indislive AND i.indisunique
                     AND NOT i.indisclustered AND NOT i.indisreplident
                     AND c.reltablespace = 0 AND c.reloptions IS NULL
                   THEN pg_get_indexdef(c.oid) END
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         LEFT JOIN pg_index i ON i.indexrelid = c.oid
         WHERE n.nspname = 'public' AND c.relname = $1",
    )
    .bind(name)
    .fetch_optional(db)
    .await?;
    row.map(|definition| definition.ok_or(DbAdminError::Message(UNEXPECTED)))
        .transpose()
}

fn matches_definition(actual: &str, name: &str, suffix: &str) -> bool {
    let Some(table_and_index) = actual.strip_prefix(&format!("CREATE UNIQUE INDEX {name} ON "))
    else {
        return false;
    };
    table_and_index
        .strip_prefix("public.")
        .unwrap_or(table_and_index)
        == format!("llm_providers USING btree {suffix}")
}

async fn complete(db: &mut PgConnection) -> Result<bool, DbAdminError> {
    let global = definition(&mut *db, GLOBAL).await?;
    let owner = definition(db, OWNER).await?;
    if owner
        .as_deref()
        .is_some_and(|actual| !matches_definition(actual, OWNER, OWNER_TARGET))
    {
        return Err(DbAdminError::Message(UNEXPECTED));
    }
    match global.as_deref() {
        Some(actual) if matches_definition(actual, GLOBAL, GLOBAL_TARGET) => Ok(owner.is_some()),
        Some(actual) if matches_definition(actual, GLOBAL, LEGACY) => Ok(false),
        _ => Err(DbAdminError::Message(UNEXPECTED)),
    }
}

async fn replace(db: &mut PgConnection) -> Result<(), DbAdminError> {
    sqlx::query("LOCK TABLE ONLY public.llm_providers IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *db)
        .await?;
    if complete(&mut *db).await? {
        return Ok(());
    }
    if !definition(&mut *db, GLOBAL)
        .await?
        .as_deref()
        .is_some_and(|actual| matches_definition(actual, GLOBAL, LEGACY))
    {
        return Err(DbAdminError::Message(UNEXPECTED));
    }
    // Both replacement indexes must be valid before releasing the legacy
    // constraint. The transaction rolls back every step on a collision.
    sqlx::query(
        "CREATE UNIQUE INDEX uq_llm_provider_catalog_code_dbadmin_new
         ON public.llm_providers (catalog_code) WHERE deleted_at IS NULL AND catalog_code <> 'openai-codex'",
    )
    .execute(&mut *db)
    .await?;
    if definition(&mut *db, OWNER).await?.is_none() {
        sqlx::query(
            "CREATE UNIQUE INDEX uq_llm_provider_chatgpt_owner
             ON public.llm_providers (user_id) WHERE deleted_at IS NULL AND catalog_code = 'openai-codex'",
        )
        .execute(&mut *db)
        .await?;
    }
    sqlx::query("DROP INDEX public.uq_llm_provider_catalog_code RESTRICT")
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "ALTER INDEX public.uq_llm_provider_catalog_code_dbadmin_new RENAME TO uq_llm_provider_catalog_code",
    )
    .execute(db)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_original_partial_index_is_recognized_for_replacement() {
        let legacy = format!("CREATE UNIQUE INDEX {GLOBAL} ON public.llm_providers USING btree {LEGACY}");
        assert!(matches_definition(&legacy, GLOBAL, LEGACY));
        assert!(!matches_definition(&legacy, GLOBAL, GLOBAL_TARGET));
        assert!(!matches_definition(&legacy.replace("(catalog_code)", "(name)"), GLOBAL, LEGACY));
        assert!(!matches_definition(&legacy.replace("llm_providers", "other_table"), GLOBAL, LEGACY));
        assert!(!matches_definition(&legacy.replace("WHERE", "INCLUDE (name) WHERE"), GLOBAL, LEGACY));
    }
}
