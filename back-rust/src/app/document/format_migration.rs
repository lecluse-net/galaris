use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError,
    ddl::Kind,
    module_actions::{Contraction, ModuleAction, Phase, Requirement},
};

const MAPPED_FORMAT: &str = "CASE document_type
    WHEN 'html' THEN 'text' WHEN 'form' THEN 'text' WHEN 'dataset' THEN 'data'
    ELSE document_type END";

pub(super) const TRANSFER: ModuleAction = ModuleAction {
    key: "app.document.format_column",
    phase: Phase::AfterExpand,
    checksum: "document-format-from-original-column-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[
        Contraction::Column {
            table: "documents",
            column: "document_type",
        },
        Contraction::Object {
            table: "documents",
            kind: Kind::CheckConstraint,
            name: "ck_documents_type",
        },
    ],
    requires_schema: &[Requirement {
        table: "documents",
        column: Some("document_format"),
    }],
    predicate: |delta| delta.column_removed("documents", "document_type"),
    apply: |connection, _| Box::pin(transfer(connection)),
    postcondition: |connection, _| Box::pin(complete(connection)),
};

async fn has_source(connection: &mut PgConnection) -> Result<bool, DbAdminError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM pg_catalog.pg_attribute
         WHERE attrelid = pg_catalog.to_regclass('public.documents')
           AND attname = 'document_type' AND attnum > 0 AND NOT attisdropped)",
    )
    .fetch_one(connection)
    .await?)
}

async fn complete(connection: &mut PgConnection) -> Result<bool, DbAdminError> {
    if !has_source(connection).await? {
        return Ok(true);
    }
    Ok(sqlx::query_scalar(&format!(
        "SELECT NOT EXISTS(SELECT FROM public.documents
            WHERE document_format IS DISTINCT FROM {MAPPED_FORMAT})",
    ))
    .fetch_one(connection)
    .await?)
}

async fn transfer(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    if has_source(connection).await? {
        sqlx::query(&format!(
            "UPDATE public.documents SET document_format = {MAPPED_FORMAT}
             WHERE document_format IS DISTINCT FROM {MAPPED_FORMAT}",
        ))
        .execute(connection)
        .await?;
    }
    Ok(())
}
