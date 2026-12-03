//! Reconcile the bundled Skill library and inherited authorization defaults.

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{
    dataset_merge::{Counts, Dataset, reconcile, transactional},
    native_action,
    native_data::Catalogue,
};
use serde::Deserialize;
use serde_json::{Map, Value};

const GROUP: &str = "app.skill";
const SYSTEM: &str = "app.skill.system";
const INSTALLED: &str = "app.skill.installed";
const CATEGORY: &str = "app.skill.galaris_category";
const CATEGORY_ASSIGNMENTS: &str = "app.skill.galaris_category_assignments";
const ASSIGNMENTS: &str = "app.skill.assignments";

pub(super) const MARKER_LIMIT: u64 = 16_384;
const DEFAULT_ROOT: &str = "/data/skills";
const ROOT_ENV: &str = "GALARIS_DBADMIN_SKILLS_ROOT";
const DRIVERS_ENV: &str = "GALARIS_DBADMIN_SKILL_DRIVERS";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seed {
    lock: i64,
    category: String,
    installation_agent_marker: String,
    plugin_development: String,
    drivers: Vec<String>,
    skills: Vec<SystemSkill>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SystemSkill {
    code: String,
    label: String,
    default_enabled: bool,
}

fn seed() -> Result<Seed, String> {
    serde_json::from_str(include_str!("bootstrap_catalogue.json"))
        .map_err(|error| format!("invalid bundled Skill declarations at {}:{}", error.line(), error.column()))
}

pub(super) fn learning_lock() -> Result<i64, String> {
    Ok(seed()?.lock)
}

fn keys(table: &str, primary: &[&str], owned: &[&str], rows: Vec<Map<String, Value>>, fill: bool) -> Dataset {
    Dataset {
        table: table.into(),
        natural_key: primary.iter().map(|name| (*name).into()).collect(),
        rows,
        update_columns: Some(owned.iter().map(|name| (*name).into()).collect()),
        update_only_null: fill,
        delete_missing: false,
    }
}

fn skill_row(code: &str, label: &str, system: bool) -> Map<String, Value> {
    Map::from_iter([
        ("code".into(), Value::from(code)),
        ("owner_agent_id".into(), Value::Null),
        ("label".into(), Value::from(label)),
        ("system".into(), Value::from(system)),
    ])
}

async fn system(database: &Settings) -> Result<Counts, String> {
    let packaged = seed()?;
    let rows = packaged.skills.iter().map(|skill| {
        let mut row = skill_row(&skill.code, &skill.label, true);
        row.insert("global_enabled".into(), Value::Bool(skill.default_enabled));
        row
    }).collect();
    reconcile(database, async |_| {
        // Bundled labels and ownership are authoritative. Activation, category
        // and any explicit administrator overrides remain unchanged.
        Ok(keys("skills", &["owner_agent_id", "code"], &["label", "system"], rows, false))
    }).await
}

pub(super) async fn catalogue_lock(
    database: &Settings, tx: &mut Transaction<'_, Postgres>, key: i64,
) -> Result<(), String> {
    query("SELECT pg_advisory_xact_lock($1)")
        .bind(key).execute(&mut **tx).await
        .map_err(|cause| format!("lock Skill catalogue: {}", database.diagnostic(&cause)))?;
    Ok(())
}

fn trim_code(name: &str) -> &str {
    name.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

pub(super) fn code(name: &str) -> Option<&str> {
    let normalized = trim_code(name);
    (normalized.len() <= 100 && normalized.split('-').all(|segment|
        !segment.is_empty() && segment.bytes().all(|digit| digit.is_ascii_lowercase() || digit.is_ascii_digit())))
        .then_some(normalized)
}

pub(super) fn fs_error(stage: &str, cause: std::io::Error) -> String {
    format!("{stage}: {cause}")
}

pub(super) fn require_directory(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => Ok(true),
        Ok(_) => Err("Invalid Skill catalogue staging directory, existing contents retained".into()),
        Err(cause) if cause.kind() == ErrorKind::NotFound => Ok(false),
        Err(cause) => Err(fs_error("inspect Skill catalogue staging directory", cause)),
    }
}

pub(super) fn ensure_skills_root(path: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(path).map_err(|cause| fs_error("initialize Skill catalogue directory", cause))?;
    let root = path.canonicalize().map_err(|cause| fs_error("resolve Skill catalogue directory", cause))?;
    for name in [".staging", ".trash"] {
        let directory = root.join(name);
        if !require_directory(&directory)? {
            match fs::create_dir(&directory) {
                Ok(()) => (),
                Err(cause) if cause.kind() == ErrorKind::AlreadyExists && require_directory(&directory)? => (),
                Err(cause) => return Err(fs_error("initialize Skill catalogue staging directory", cause)),
            }
        }
    }
    Ok(root)
}

fn pending_code(path: &Path) -> Result<Option<String>, String> {
    let info = match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() => info,
        Ok(_) => return Err("Invalid pending Skill ownership marker, existing contents retained".into()),
        Err(cause) if cause.kind() == ErrorKind::NotFound => return Ok(None),
        Err(cause) => return Err(fs_error("inspect pending Skill ownership marker", cause)),
    };
    if info.len() > MARKER_LIMIT {
        return Err("Invalid pending Skill ownership marker, existing contents retained".into());
    }
    let stream = File::open(path).map_err(|cause| fs_error("open pending Skill ownership marker", cause))?;
    let mut bytes = Vec::new();
    stream.take(MARKER_LIMIT + 1).read_to_end(&mut bytes)
        .map_err(|cause| fs_error("read pending Skill ownership marker", cause))?;
    if bytes.len() as u64 > MARKER_LIMIT {
        return Err("Invalid pending Skill ownership marker, existing contents retained".into());
    }
    let marker: Value = serde_json::from_slice(&bytes)
        .map_err(|_| "Invalid pending Skill ownership marker, existing contents retained")?;
    let code_key = match marker.get("direction") {
        None => "target_code", // Older markers were releases before direction was persisted.
        Some(direction) if direction.as_str() == Some("release") => "target_code",
        Some(_) => "code",
    };
    let pending = marker.get(code_key).and_then(Value::as_str)
        .filter(|name| code(name) == Some(*name))
        .ok_or("Invalid pending Skill ownership marker, existing contents retained")?;
    Ok(Some(pending.into()))
}

fn pending_codes(root: &Path) -> Result<BTreeSet<String>, String> {
    let base = root.join(".staging").join("releases");
    if !require_directory(&base)? {
        return Ok(BTreeSet::new());
    }
    let mut result = BTreeSet::new();
    for entry in fs::read_dir(base).map_err(|cause| fs_error("list pending Skill ownership operations", cause))? {
        let entry = entry.map_err(|cause| fs_error("read pending Skill ownership operation", cause))?;
        let kind = entry.file_type().map_err(|cause| fs_error("inspect pending Skill ownership operation", cause))?;
        if kind.is_symlink() {
            return Err("Invalid Skill catalogue ownership staging, existing contents retained".into());
        }
        if kind.is_dir() {
            let operation = entry.path();
            if let Some(code) = pending_code(&operation.join("state.json"))? {
                result.insert(code);
            } else if require_directory(&operation.join("original"))?
                || require_directory(&operation.join("rollback-target"))?
            {
                // Before publication no original can have moved. If the
                // receipt marker is lost, do not index a potentially live target.
                return Err("Ownership release originals retained without their state marker".into());
            }
        }
    }
    Ok(result)
}

fn scan_installed(root: &Path, packaged: &Seed) -> Result<Vec<Map<String, Value>>, String> {
    let root = ensure_skills_root(root)?;
    let pending = pending_codes(&root)?;
    let mut directories = fs::read_dir(root).map_err(|cause| fs_error("list Skill catalogue directories", cause))?
        .collect::<Result<Vec<_>, _>>().map_err(|cause| fs_error("read Skill catalogue directory entry", cause))?;
    directories.sort_by_key(|entry| entry.file_name());
    let mut rows = Vec::new();
    for entry in directories {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with('.') || !entry.file_type()
            .map_err(|cause| fs_error("inspect Skill catalogue directory entry", cause))?.is_dir()
        {
            continue;
        }
        let Some(code) = code(name) else { continue };
        if packaged.skills.iter().any(|skill| skill.code == code) || pending.contains(code) {
            continue;
        }
        if code == "personnal" {
            return Err("Legacy generic skill 'personnal' conflicts with the reserved URI branch; preserve and rename it explicitly".into());
        }
        // Like the Python dataset, an installed directory is indexed even
        // if its package is invalid. Runtime admission still validates the
        // package before it can expose instructions or scripts.
        rows.push(skill_row(code, code, false));
    }
    Ok(rows)
}

async fn installed(database: &Settings) -> Result<Counts, String> {
    let packaged = seed()?;
    let root = skills_root()?;
    reconcile(database, async |tx| {
        catalogue_lock(database, tx, packaged.lock).await?;
        let rows = scan_installed(&root, &packaged)?;
        // Installed rows remain administrator-owned even if their directory
        // later disappears. Never adopt personal or in-flight packages.
        Ok(keys("skills", &["owner_agent_id", "code"], &[], rows, false))
    }).await
}

pub(super) fn skills_root() -> Result<PathBuf, String> {
    let root = std::env::var_os(ROOT_ENV).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(DEFAULT_ROOT));
    if !root.is_absolute() {
        return Err("Skill catalogue directory must be absolute".into());
    }
    Ok(root)
}

async fn category(database: &Settings) -> Result<Counts, String> {
    let rows = vec![Map::from_iter([("label".into(), Value::from(seed()?.category))])];
    reconcile(database, async |_| Ok(keys("skill_categories", &["label"], &[], rows, false))).await
}

async fn category_assignments(database: &Settings) -> Result<Counts, String> {
    let packaged = seed()?;
    reconcile(database, async |tx| {
        let id: Option<i32> = query_scalar(
            "SELECT id FROM public.skill_categories WHERE label = $1 AND deleted_at IS NULL",
        ).bind(&packaged.category).fetch_optional(&mut **tx).await
            .map_err(|cause| format!("read Skill default category: {}", database.diagnostic(&cause)))?;
        let id = id.ok_or("DbAdmin could not resolve the Galaris skill category")?;
        let rows = packaged.skills.iter()
            .filter(|skill| skill.code == "galaris" || skill.code.starts_with("galaris-"))
            .map(|skill| Map::from_iter([
                ("code".into(), Value::from(skill.code.as_str())),
                ("owner_agent_id".into(), Value::Null),
                ("category_id".into(), Value::from(id)),
            ])).collect();
        Ok(keys("skills", &["owner_agent_id", "code"], &["category_id"], rows, true))
    }).await
}

fn registered_drivers(packaged: &Seed) -> Result<Vec<String>, String> {
    let drivers = match std::env::var(DRIVERS_ENV) {
        Ok(raw) => serde_json::from_str::<Vec<String>>(&raw)
            .map_err(|_| "invalid Skill catalogue agent-driver list")?,
        Err(std::env::VarError::NotPresent) => packaged.drivers.clone(),
        Err(_) => return Err("invalid Skill catalogue agent-driver list".into()),
    };
    if drivers.is_empty() || drivers.iter().any(|driver| driver.is_empty() || trim_code(driver) != driver) {
        return Err("invalid Skill catalogue agent-driver list".into());
    }
    Ok(drivers)
}

async fn assignments(database: &Settings) -> Result<Counts, String> {
    let packaged = seed()?;
    let drivers = registered_drivers(&packaged)?;
    transactional(database, async |tx| {
        catalogue_lock(database, tx, packaged.lock).await?;
        let count = query(
            "INSERT INTO public.agent_skills (agent_id, skill_id, active)
             SELECT a.id, s.id,
                CASE WHEN s.code = $2 AND a.id::text = p.value THEN true END
             FROM public.agents AS a
             CROSS JOIN public.skills AS s
             LEFT JOIN public.params AS p ON p.name = $3
             WHERE a.deleted_at IS NULL AND a.agent_driver = ANY($1)
               AND s.deleted_at IS NULL AND s.owner_agent_id IS NULL
               AND NOT EXISTS (SELECT 1 FROM public.agent_skills existing
                               WHERE existing.agent_id=a.id AND existing.skill_id=s.id)
             ON CONFLICT (agent_id, skill_id) DO NOTHING",
        ).bind(&drivers).bind(&packaged.plugin_development).bind(&packaged.installation_agent_marker)
            .execute(&mut **tx).await
            .map_err(|cause| format!("fill inherited Skill assignments: {}", database.diagnostic(&cause)))?
            .rows_affected();
        Ok(Counts::from_writes(count, 0))
    }).await
}

/// Register the existing graph keys. The caller must also register mandatory Service connections and Params.
pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_dataset(GROUP, SYSTEM, &["app.services.mandatory.connections"], true, system)?;
    catalogue.register_dataset(GROUP, INSTALLED, &[SYSTEM], true, installed)?;
    catalogue.register_dataset(GROUP, CATEGORY, &[INSTALLED], true, category)?;
    catalogue.register_dataset(GROUP, CATEGORY_ASSIGNMENTS, &[CATEGORY], true, category_assignments)?;
    catalogue.register_dataset(GROUP, ASSIGNMENTS, &[CATEGORY_ASSIGNMENTS, "core.params.declarations"], true, assignments)?;
    catalogue.register_reconciler(
        GROUP, "app.skill.ownership_recovery", &[ASSIGNMENTS], true,
        async |ctx| {
            let packaged = seed()?;
            let root = skills_root()?;
            super::ownership_recovery::recover(ctx.database, &root, packaged.lock, ctx.report).await
        },
    )
}

pub fn register_actions(catalogue: &mut native_action::Catalogue) -> Result<(), String> {
    super::rename_tool::register(catalogue)?;
    super::legacy_learning::register(catalogue)
}
