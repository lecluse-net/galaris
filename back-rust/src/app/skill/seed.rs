use serde::Serialize;
use sqlx::PgConnection;

use super::{
    ownership,
    service::{self, CatalogueChange, SYSTEM},
    storage::{self, Library},
};
use crate::core::dbadmin::DbAdminError;

#[derive(Default, Serialize)]
pub(super) struct Result {
    created: usize,
    restored: usize,
    invalid_directories: Vec<String>,
}

impl Result {
    fn record(&mut self, change: CatalogueChange) {
        match change {
            CatalogueChange::Created => self.created += 1,
            CatalogueChange::Restored => self.restored += 1,
            CatalogueChange::Present => (),
        }
    }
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
    let mut result = Result {
        invalid_directories: scan.invalid,
        ..Default::default()
    };
    for &(code, label, enabled) in SYSTEM {
        result.record(service::ensure_catalogued_skill(db, code, label, true, enabled).await?);
    }
    for code in scan.installed {
        result.record(service::ensure_catalogued_skill(db, &code, &code, false, false).await?);
    }
    let category: i32 =
        sqlx::query_scalar("SELECT id FROM public.skill_categories WHERE label='Galaris'")
            .fetch_optional(&mut *db)
            .await?
            .unwrap_or_default();
    let category: i32 = if category == 0 {
        sqlx::query_scalar(
            "INSERT INTO public.skill_categories(label) VALUES('Galaris') RETURNING id",
        )
        .fetch_one(&mut *db)
        .await?
    } else {
        sqlx::query(
            "UPDATE public.skill_categories SET deleted_at=NULL,deleted_by=NULL
                     WHERE id=$1 AND deleted_at IS NOT NULL",
        )
        .bind(category)
        .execute(&mut *db)
        .await?;
        category
    };
    let codes: Vec<&str> = SYSTEM.iter().map(|(code, _, _)| *code).collect();
    sqlx::query(
        "UPDATE public.skills SET category_id=$1 WHERE owner_agent_id IS NULL
                 AND deleted_at IS NULL AND code=ANY($2) AND category_id IS NULL",
    )
    .bind(category)
    .bind(codes)
    .execute(&mut *db)
    .await?;
    service::seed_assignments(db).await?;
    Ok(result)
}
