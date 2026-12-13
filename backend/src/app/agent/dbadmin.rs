//! Reference data initialization and historical assistant identity preservation.

use sqlx::PgConnection;

use super::defaults::{lock_installation, marker, write_marker};
use crate::core::dbadmin::{
    DbAdminError,
    ddl::Kind,
    module_actions::{Contraction, ModuleAction, Phase, Requirement},
};

pub(super) const INITIAL_TITLES: ModuleAction = ModuleAction {
    key: "app.agent.initial_titles",
    phase: Phase::AfterExpand,
    checksum: "initial-i18n-mr-ms",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[Requirement {
        table: "titles",
        column: None,
    }],
    predicate: |delta| delta.table_added("titles"),
    apply: |db, _| Box::pin(initialize_titles(db)),
    postcondition: |db, _| Box::pin(initial_titles_complete(db)),
};

const TITLE_DATA: &str = "VALUES ('agent_titles.mr','M'),('agent_titles.ms','F')";

async fn initialize_titles(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let sql = format!("INSERT INTO public.titles(label,gender)
        SELECT v.label,v.gender::char(1) FROM ({TITLE_DATA}) v(label,gender)
        WHERE NOT EXISTS (SELECT FROM public.titles t WHERE t.label=v.label AND t.gender::text=v.gender)");
    sqlx::query(&sql).execute(db).await?;
    Ok(())
}

async fn initial_titles_complete(db: &mut PgConnection) -> Result<bool, DbAdminError> {
    let sql = format!("SELECT NOT EXISTS (
        SELECT FROM ({TITLE_DATA}) v(label,gender)
        WHERE NOT EXISTS (SELECT FROM public.titles t WHERE t.label=v.label AND t.gender::text=v.gender)
    )");
    Ok(sqlx::query_scalar(&sql).fetch_one(db).await?)
}

pub(super) const PRESERVE_GALARIS_IDENTITY: ModuleAction = ModuleAction {
    key: "app.agent.galaris_identity",
    phase: Phase::AfterExpand,
    checksum: "global-parameter-preserves-initial-agent-id",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[
        Contraction::Column {
            table: "agents",
            column: "initialization_key",
        },
        Contraction::Object {
            table: "agents",
            kind: Kind::UniqueConstraint,
            name: "agents_initialization_key_key",
        },
    ],
    requires_schema: &[
        Requirement {
            table: "params",
            column: Some("value"),
        },
        Requirement {
            table: "agents",
            column: Some("initialization_key"),
        },
    ],
    predicate: |delta| delta.column_removed("agents", "initialization_key"),
    apply: |db, _| Box::pin(preserve_identity(db)),
    postcondition: |db, _| Box::pin(identity_preserved(db)),
};

async fn legacy_identity(db: &mut PgConnection) -> Result<Option<i32>, DbAdminError> {
    lock_installation(db).await?;
    let rows = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE initialization_key='galaris' ORDER BY id LIMIT 2 FOR SHARE",
    ).fetch_all(db).await?;
    match rows.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some(*id)),
        _ => Err(DbAdminError::Message(
            "Several Agents have the historical Galaris initialization marker",
        )),
    }
}

async fn preserve_identity(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let Some(id) = legacy_identity(db).await? else {
        return Ok(());
    };
    if !write_marker(db, id).await? && marker(db, true).await? != Some(id.to_string()) {
        return Err(DbAdminError::Message(
            "The historical Galaris assistant differs from the installation pointer",
        ));
    }
    Ok(())
}

async fn identity_preserved(db: &mut PgConnection) -> Result<bool, DbAdminError> {
    let Some(id) = legacy_identity(db).await? else {
        return Ok(true);
    };
    Ok(marker(db, false).await? == Some(id.to_string()))
}
