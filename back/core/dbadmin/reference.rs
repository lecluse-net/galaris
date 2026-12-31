//! Optional PostgreSQL catalogue compiled by the caller in an empty database.
use super::{
    DbAdmin, Connection, DbAdminError, PgConnection, StagedColumns,
    compile_models, ddl::Schema, fingerprint, model_source, prepare_extensions,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    source: String,
    pub(super) target: Schema,
}

fn source_fingerprint(catalogue: &DbAdmin<impl Sync>) -> String {
    // Planner and storage settings are applied separately from CREATE TABLE.
    let mut source = model_source(catalogue);
    for model in &catalogue.models {
        for column in model.columns {
            if let Some(options) = column.declared_options().filter(|o| !o.is_empty()) {
                source.push_str(&format!("{}.{}/{options:?}\n", model.table, column.name));
            }
        }
    }
    fingerprint(&source)
}

impl<C: Sync + 'static> DbAdmin<C> {
    pub async fn compile_reference(&self, db: &mut PgConnection) -> Result<Reference, DbAdminError> {
        let mut tx = db.begin().await?;
        prepare_extensions(&mut tx, self.config.extensions).await?;
        let target = compile_models(
            "public", &mut tx, &self.models, &self.enums, &self.objects,
            &self.row_security, &StagedColumns::new(),
        ).await?;
        tx.rollback().await?;
        Ok(Reference {
            source: source_fingerprint(self),
            target,
        })
    }
}

impl Reference {
    pub(super) fn matches(&self, catalogue: &DbAdmin<impl Sync>) -> bool {
        self.source == source_fingerprint(catalogue)
    }

    pub fn decode(bytes: &[u8], checksum: &str) -> Result<Reference, DbAdminError> {
        if hex::encode(Sha256::digest(bytes)) != checksum {
            return Err(DbAdminError::Message("DbAdmin reference checksum mismatch"));
        }
        serde_json::from_slice(bytes).map_err(|error| {
            DbAdminError::Plan(format!("Invalid DbAdmin reference: {error}"))
        })
    }
}

pub(super) async fn model_target(
    connection: &mut PgConnection,
    catalogue: &DbAdmin<impl Sync>,
    staged: &StagedColumns,
) -> Result<Schema, DbAdminError> {
    // The packaged reference is an optimization. Never execute an unverified
    // target. Rebuild it from the binary in a rollback-only schema instead.
    let cached = catalogue.config.reference.map(|load| load().and_then(|data| {
        if data.matches(catalogue) {
            Ok(data)
        } else {
            Err(DbAdminError::Message("DbAdmin reference does not match the installed models"))
        }
    }));
    let target = match cached {
        Some(Ok(data)) => data.target.clone(),
        other => {
            if let Some(Err(error)) = other {
                tracing::warn!(%error, "Rebuilding DbAdmin reference from installed models");
            }
            return compile_models(
                &format!("dbadmin_rust_{}", uuid::Uuid::new_v4().simple()),
                connection, &catalogue.models, &catalogue.enums, &catalogue.objects,
                &catalogue.row_security, staged,
            ).await;
        }
    };
    stage(target, staged)
}

pub(super) fn stage(mut target: Schema, staged: &StagedColumns) -> Result<Schema, DbAdminError> {
    for (table, name) in staged {
        let column = target.tables.get_mut(table)
            .and_then(|table| table.columns.iter_mut().find(|column| column.name == *name))
            .ok_or_else(|| DbAdminError::Plan(format!("Missing staged column {table}.{name}")))?;
        column.nullable = true;
    }
    Ok(target)
}
