//! Skill package browser. A reference is resolved against the live Agent
//! catalogue before opening a file beneath its pinned package directory.
mod generated;
use super::runtime;
use crate::{app::services::native_capabilities as caps, core::http::ApiError};
use axum::http::StatusCode;
pub(crate) use generated::{
    authorize_service_skill, stage_service_skill, validate_service_skill, verify_service_skill,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

pub(crate) const MAX_FILE_SIZE: u64 = super::storage::MAX_UPLOAD;

#[derive(sqlx::FromRow)]
pub(crate) struct Package {
    #[sqlx(skip)]
    library: super::storage::Library,
    pub(crate) id: i32,
    pub(crate) code: String,
    pub(crate) label: String,
    pub(crate) owner: Option<i32>,
    pub(crate) owner_name: Option<String>,
    pub(crate) category: Option<i32>,
    pub(crate) category_label: Option<String>,
    pub(crate) revision: i32,
    modified_at: chrono::DateTime<chrono::Utc>,
    system: bool,
    enabled: bool,
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Skill package unavailable")
}

pub(crate) struct Catalogue {
    pub(crate) packages: Vec<Package>,
    pub(crate) personal_owner: Option<(i32, String)>,
}

pub(crate) async fn catalogue(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    direct_owner: Option<i32>,
    package: Option<&str>,
) -> Result<Catalogue, ApiError> {
    if package.is_some_and(|code| !valid_code(code)) {
        return Err(unavailable());
    }
    if !runtime::try_read_catalogue(tx).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Skill catalogue is changing",
        ));
    }
    let scope = match caps::lock_skill_account(tx, agent).await? {
        Some(id) => caps::local_management_scope(tx, id)
            .await
            .map_err(|_| unavailable())?
            .unwrap_or_else(|| "personal".into()),
        None => "usage".into(),
    };
    let admin = matches!(scope.as_str(), "team" | "all");
    let owners = match scope.as_str() {
        "personal" => vec![agent],
        "team" => caps::resource_owners(tx, agent, "skills")
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?,
        _ => Vec::new(),
    };
    let visibility = if scope == "all" {
        // All packages are already selected by the live management scope.
        runtime::Visibility::shared(agent, false)
    } else {
        let docs = caps::documentation_source_access(tx, agent).await.is_ok();
        if package.is_some() && direct_owner.is_none() {
            runtime::Visibility::shared(agent, docs)
        } else {
            runtime::Visibility::current(tx, agent, docs).await?
        }
    };
    // Managed owners without packages are directly addressable, but must
    // never turn a listing of personal packages into an agent directory.
    // Pin a directly addressed owner even for a single package. A shared
    // guide has neither a personal owner nor an empty owner folder to show.
    let personal_owner = match direct_owner.or_else(|| (!admin && package.is_none()).then_some(agent)) {
        Some(owner) if owner == agent || scope == "all" || owners.contains(&owner) => {
            crate::app::agent::lock_label(tx, owner).await?.map(|name| (owner, name))
        }
        Some(_) => return Err(unavailable()),
        None => None,
    };
    let mut packages = visibility.query::<Package>(concat!(
        include_str!("eligible.sql"),
        " SELECT s.id,s.code,s.label,s.owner_agent_id AS owner,s.revision,s.system,s.enabled,
        coalesce(s.updated_at,s.created_at) AS modified_at,
        c.id AS category,c.label AS category_label,CASE WHEN a.id IS NOT NULL THEN trim(concat_ws(' ',a.first_name,a.last_name)) END AS owner_name
        FROM public.skills s LEFT JOIN public.skill_categories c ON c.id=s.category_id AND c.deleted_at IS NULL
        LEFT JOIN public.agents a ON a.id=s.owner_agent_id AND a.deleted_at IS NULL
        WHERE s.deleted_at IS NULL AND (s.owner_agent_id IS NULL OR a.id IS NOT NULL)
          AND (s.id IN (SELECT id FROM eligible) OR s.owner_agent_id=ANY($6)
               OR ($7 AND s.owner_agent_id IS NULL) OR $8)
          AND ($9::integer IS NULL OR s.owner_agent_id=$9)
          AND ($10::text IS NULL OR (s.code=$10 AND s.owner_agent_id IS NOT DISTINCT FROM $9))
        ORDER BY s.id",
    ))
    .bind(owners)
    .bind(admin)
    .bind(scope == "all")
    .bind(direct_owner)
    .bind(package.map(str::to_owned))
    .fetch_all(&mut **tx)
    .await?;
    // Capture the active library before leaving the task for blocking I/O.
    let library = runtime::runtime_library();
    for package in &mut packages {
        package.library = library.clone();
    }
    let packages = if !admin && scope != "personal" {
        tokio::task::spawn_blocking(move || {
            packages
                .into_iter()
                .filter(|p| library.inspect(&p.code, p.owner).valid)
                .collect()
        })
        .await
        .map_err(|_| unavailable())?
    } else {
        packages
    };
    Ok(Catalogue {
        packages,
        personal_owner,
    })
}

pub(crate) fn valid_code(code: &str) -> bool {
    super::storage::valid_code(code)
}

impl Package {
    pub(crate) fn metadata(&self) -> Value {
        let inspect = self.library.inspect(&self.code, self.owner);
        json!({"id":self.id,"code":self.code,"label":self.label,"owner_agent_id":self.owner,
            "kind":if self.owner.is_some(){"personal"}else{"generic"},"modified_at":self.modified_at,
            "category_id":self.category,"revision":self.revision,"system":self.system,"enabled":self.enabled,
            "description":inspect.description,"available":inspect.available,"valid":inspect.valid,
            "file_count":inspect.file_count,"total_size":inspect.total_size})
    }
    fn entries(&self) -> Result<Vec<super::storage::Entry>, ApiError> {
        self.library
            .package(&self.code, self.owner)
            .and_then(|p| p.list())
            .map_err(|_| unavailable())
    }
    pub(crate) fn files(&self) -> Result<Vec<(String, u64)>, ApiError> {
        Ok(self
            .entries()?
            .into_iter()
            .map(|f| (f.path, f.size))
            .collect())
    }
    pub(crate) fn files_with_types(&self) -> Result<Vec<(String, u64, bool)>, ApiError> {
        Ok(self
            .entries()?
            .into_iter()
            .map(|f| (f.path, f.size, f.text))
            .collect())
    }
    pub(crate) fn read(&self, path: &str) -> Result<Vec<u8>, ApiError> {
        self.read_limit(path, 64 * 1024 * 1024)
    }
    pub(crate) fn read_limit(&self, path: &str, limit: u64) -> Result<Vec<u8>, ApiError> {
        self.library
            .package(&self.code, self.owner)
            .and_then(|p| p.read_limit(path, limit.min(64 * 1024 * 1024)))
            .map_err(|_| unavailable())
    }
}
