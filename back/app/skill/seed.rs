use serde::Serialize;
use sqlx::PgConnection;

use super::{
    ownership,
    service::{self, SYSTEM},
    storage::{self, Library},
};
use crate::core::dbadmin::DbAdminError;

#[derive(Default, Serialize)]
pub(super) struct Result {
    created: usize,
    restored: usize,
    invalid_directories: Vec<String>,
}

pub(super) async fn synchronize(db: &mut PgConnection) -> std::result::Result<(), DbAdminError> {
    service::lock_catalogue(db).await?;
    let library = Library::default();
    ownership::recover_pending(db, &library, None)
        .await
        .map_err(|error| {
            tracing::error!(?error, "Skill ownership recovery could not finish");
            DbAdminError::Message("Skill ownership recovery could not finish")
        })?;
    let report = tokio::task::spawn_blocking(move || scan(library))
        .await
        .map_err(|_| DbAdminError::Message("Skill catalogue scanner failed"))?
        .map_err(|error| {
            tracing::warn!(?error, "Skill catalogue could not be enumerated");
            DbAdminError::Message("Skill catalogue could not be enumerated")
        })?;
    apply(db, report).await?;
    Ok(())
}

pub(super) struct Scan {
    installed: Vec<String>,
    invalid: Vec<String>,
}

pub(super) fn scan(library: Library) -> std::result::Result<Scan, storage::Error> {
    let mut invalid = SYSTEM
        .iter()
        .filter(|(code, _, _)| !library.inspect(code, None).valid)
        .map(|(code, _, _)| (*code).to_owned())
        .collect::<Vec<_>>();
    let mut installed = Vec::new();
    for code in library.installed_directories()? {
        if !storage::valid_code(&code) {
            invalid.push(code);
            continue;
        }
        if storage::system(&code) {
            continue;
        }
        if code == "personnal" {
            return Err(storage::Error::Conflict(
                "La compétence historique 'personnal' doit être renommée sans perdre son contenu",
            ));
        }
        if !library.inspect(&code, None).valid {
            invalid.push(code.clone());
        }
        installed.push(code);
    }
    Ok(Scan { installed, invalid })
}

pub(super) async fn apply(
    db: &mut PgConnection,
    scan: Scan,
) -> std::result::Result<Result, sqlx::Error> {
    let (created, restored) = service::seed_catalogue(db, &scan.installed).await?;
    Ok(Result {
        created,
        restored,
        invalid_directories: scan.invalid,
    })
}
