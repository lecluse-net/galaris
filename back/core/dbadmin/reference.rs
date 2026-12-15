//! Compile PostgreSQL expressions once in the isolated image build. The installed
//! server compares the resulting catalogue in memory, including staged upgrades.
use super::{
    ACTIVE, BTreeMap, Catalogue, Connection, DbAdminError, PgConnection, StagedColumns,
    catalogue, compile_models, ddl::Schema, fingerprint, model_source, models, prepare_extensions,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

const PATH: &str = "/opt/galaris-dbadmin.json";
const CHECKSUM: &str = "/opt/galaris-dbadmin.sha256";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    postgres_major: i32,
    source: String,
    target: Schema,
    journal: Schema,
}

async fn postgres_major(db: &mut PgConnection) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar("SELECT current_setting('server_version_num')::integer / 10000")
        .fetch_one(db)
        .await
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
    let journal = compile_models(
        "public", &mut tx, models::JOURNAL, &[], &[], &BTreeMap::new(), &StagedColumns::new(),
    ).await?;
    tx.rollback().await?;
    let reference = Reference {
        postgres_major: postgres_major(&mut db).await?,
        source: source_fingerprint(&active),
        target,
        journal,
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

pub(super) async fn verify_server(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let expected = reference()?.postgres_major;
    let actual = postgres_major(db).await?;
    if actual != expected {
        return Err(DbAdminError::Plan(format!(
            "DbAdmin reference requires PostgreSQL {expected}, connected to PostgreSQL {actual}"
        )));
    }
    Ok(())
}

pub(super) fn journal_target() -> Result<Schema, DbAdminError> {
    Ok(reference()?.journal.clone())
}

pub(super) async fn model_target(
    _connection: &mut PgConnection,
    catalogue: &Catalogue,
    staged: &StagedColumns,
) -> Result<Schema, DbAdminError> {
    let data = reference()?;
    if data.source != source_fingerprint(catalogue) {
        // Tests inject synthetic modules that do not exist in the installed binary.
        #[cfg(test)]
        return compile_models(
            &format!("dbadmin_rust_{}", uuid::Uuid::new_v4().simple()),
            _connection, &catalogue.models, &catalogue.enums, &catalogue.objects,
            &catalogue.row_security, staged,
        ).await;
        #[cfg(not(test))]
        return Err(DbAdminError::Message("DbAdmin reference does not match the installed models"));
    }
    let mut target = data.target.clone();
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
    fn valid_json_with_altered_target_or_journal_is_rejected() {
        let bytes = std::fs::read(PATH).unwrap();
        let digest = std::fs::read_to_string(CHECKSUM).unwrap();
        decode(&bytes, digest.trim()).unwrap();
        for section in ["target", "journal"] {
            let mut reference: Reference = serde_json::from_slice(&bytes).unwrap();
            let schema = if section == "target" {
                &mut reference.target
            } else {
                &mut reference.journal
            };
            assert!(schema.tables.remove("dbadmin_runs").is_some());
            let changed = serde_json::to_vec(&reference).unwrap();
            assert!(matches!(
                decode(&changed, digest.trim()),
                Err(DbAdminError::Message("DbAdmin reference checksum mismatch"))
            ));
        }
    }

    /// Compare the entire packaged catalogue to the former PostgreSQL compiler
    /// on the test server, including nullable expansion and journal bootstrap.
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
        let journal = compile_models(
            "dbadmin_rust_comparison", &mut tx, models::JOURNAL, &[], &[],
            &BTreeMap::new(), &StagedColumns::new(),
        ).await.unwrap();
        assert_eq!(data.journal, journal);
        tx.rollback().await.unwrap();
    }
}

#[cfg(test)]
pub(super) use tests::compare_compilers;
