//! Compile PostgreSQL expressions once in the isolated image build. The installed
//! server compares the resulting catalogue in memory, including staged upgrades.
use super::{
    ACTIVE, Catalogue, Connection, DbAdminError, PgConnection, StagedColumns,
    catalogue, compile_models, ddl::Schema, fingerprint, model_source, prepare_extensions,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

const PATH: &str = "/opt/galaris-dbadmin.json";
const CHECKSUM: &str = "/opt/galaris-dbadmin.sha256";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    source: String,
    target: Schema,
}

fn source_fingerprint(catalogue: &Catalogue) -> String {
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

pub(crate) async fn build_reference() -> Result<(), Box<dyn std::error::Error>> {
    // No application settings or network access. The build provides an empty
    // PostgreSQL cluster on this private Unix socket.
    let options = sqlx::postgres::PgConnectOptions::new()
        .socket("/build-dbadmin")
        .username("postgres")
        .database("postgres");
    let mut db = PgConnection::connect_with(&options).await?;
    let mut tx = db.begin().await?;
    prepare_extensions(&mut tx).await?;
    let active = catalogue(ACTIVE)?;
    let target = compile_models(
        "public", &mut tx, &active.models, &active.enums, &active.objects,
        &active.row_security, &StagedColumns::new(),
    ).await?;
    tx.rollback().await?;
    let reference = Reference {
        source: source_fingerprint(&active),
        target,
    };
    println!("{}", serde_json::to_string(&reference)?);
    Ok(())
}

fn reference() -> Result<&'static Reference, DbAdminError> {
    static DATA: OnceLock<Reference> = OnceLock::new();
    if let Some(data) = DATA.get() {
        return Ok(data);
    }
    let bytes = std::fs::read(PATH).map_err(|error| {
        DbAdminError::Plan(format!("Cannot read DbAdmin reference {PATH}: {error}"))
    })?;
    let checksum = std::fs::read_to_string(CHECKSUM).map_err(|error| {
        DbAdminError::Plan(format!("Cannot read DbAdmin checksum {CHECKSUM}: {error}"))
    })?;
    let data = decode(&bytes, checksum.trim())?;
    Ok(DATA.get_or_init(|| data))
}

fn decode(bytes: &[u8], checksum: &str) -> Result<Reference, DbAdminError> {
    if hex::encode(Sha256::digest(bytes)) != checksum {
        return Err(DbAdminError::Message("DbAdmin reference checksum mismatch"));
    }
    serde_json::from_slice(bytes).map_err(|error| {
        DbAdminError::Plan(format!("Invalid DbAdmin reference {PATH}: {error}"))
    })
}

pub(super) async fn model_target(
    connection: &mut PgConnection,
    catalogue: &Catalogue,
    staged: &StagedColumns,
) -> Result<Schema, DbAdminError> {
    // The packaged reference is an optimization. Never execute an unverified
    // target. Rebuild it from the binary in a rollback-only schema instead.
    let cached = reference().and_then(|data| {
        if data.source == source_fingerprint(catalogue) {
            Ok(data)
        } else {
            Err(DbAdminError::Message("DbAdmin reference does not match the installed models"))
        }
    });
    let mut target = match cached {
        Ok(data) => data.target.clone(),
        Err(error) => {
            tracing::warn!(%error, "Rebuilding DbAdmin reference from installed models");
            return compile_models(
                &format!("dbadmin_rust_{}", uuid::Uuid::new_v4().simple()),
                connection, &catalogue.models, &catalogue.enums, &catalogue.objects,
                &catalogue.row_security, staged,
            ).await;
        }
    };
    for (table, name) in staged {
        let column = target.tables.get_mut(table)
            .and_then(|table| table.columns.iter_mut().find(|column| column.name == *name))
            .ok_or_else(|| DbAdminError::Plan(format!("Missing staged column {table}.{name}")))?;
        column.nullable = true;
    }
    Ok(target)
}

#[cfg(test)]
#[path = "tests/reference/mod.rs"]
mod tests;

#[cfg(test)]
pub(super) use tests::compare_compilers;
