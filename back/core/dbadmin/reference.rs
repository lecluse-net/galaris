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
mod tests {
    use super::*;

    #[test]
    fn valid_json_with_altered_target_is_rejected() {
        let bytes = std::fs::read(PATH).unwrap();
        let digest = std::fs::read_to_string(CHECKSUM).unwrap();
        decode(&bytes, digest.trim()).unwrap();
        {
            let mut reference: Reference = serde_json::from_slice(&bytes).unwrap();
            assert!(reference.target.tables.remove("users").is_some());
            let changed = serde_json::to_vec(&reference).unwrap();
            assert!(matches!(
                decode(&changed, digest.trim()),
                Err(DbAdminError::Message("DbAdmin reference checksum mismatch"))
            ));
        }
    }

    /// Compare the entire packaged catalogue to the former PostgreSQL compiler
    /// on the test server, including nullable expansion.
    pub(in crate::core::dbadmin) async fn compare_compilers(db: &mut PgConnection) {
        let active = catalogue(ACTIVE).unwrap();
        let data = reference().unwrap();
        assert_eq!(data.source, source_fingerprint(&active));
        let mut tx = db.begin().await.unwrap();
        prepare_extensions(&mut tx).await.unwrap();
        for staged in [
            StagedColumns::new(),
            StagedColumns::from([("users".into(), "email".into())]),
        ] {
            let previous = compile_models(
                "dbadmin_rust_comparison", &mut tx, &active.models, &active.enums,
                &active.objects, &active.row_security, &staged,
            ).await.unwrap();
            let packaged = model_target(&mut tx, &active, &staged).await.unwrap();
            assert_eq!(packaged, previous);
        }
        tx.rollback().await.unwrap();
    }
}

#[cfg(test)]
pub(super) use tests::compare_compilers;
