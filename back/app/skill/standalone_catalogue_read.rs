//! Generic Skill browser views. The transport supplies the live authorized
//! snapshot; local directories provide metadata and read-only previews.

use std::{fs::File, io::Read, path::Path, sync::OnceLock};

use galaris_database::{Error, PgConnection, PgRow, Postgres, Row, query};
use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, Dir, FileType, Mode, OFlags, fstat, open, openat, statat},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_saphyr::{DuplicateKeyPolicy, MergeKeyPolicy, budget, from_str_with_options, options};

#[path = "standalone_authorization.rs"]
pub mod authorization;
#[path = "bootstrap_chat.rs"]
pub mod bootstrap_chat;
#[path = "bootstrap_chat_catalogue.rs"]
pub mod bootstrap_chat_catalogue;
#[path = "standalone_personal_read.rs"]
pub mod personal;

pub const READ_PRIVILEGES: &[&str] = &["SKILL_ACCESS", "SKILL_EDIT", "SKILL_ASSIGN"];
const VOLUME_ROOT: &str = "/data/skills";
const SYSTEM_ROOT: &str = "/opt/galaris/system-skills";
const MAX_FILES: usize = 2_000;
const MAX_NODES: usize = 8_000;
const MAX_DEPTH: usize = 64;
const MAX_INSTALLED_BYTES: u64 = 200 * 1024 * 1024;
const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;
const MAX_FRONTMATTER_BYTES: usize = 64 * 1024;
const SYMLINK: &str = "Les liens symboliques ne sont pas autorisés";
const PACKAGE_MISSING: &str = "Répertoire absent";
const MARKDOWN_MISSING: &str = "Le répertoire ne contient pas de fichier SKILL.md";

#[derive(Deserialize)]
struct Bundled {
    drivers: Vec<String>,
    skills: Vec<BundledSkill>,
}

#[derive(Deserialize)]
struct BundledSkill {
    code: String,
}

fn bundled() -> Result<&'static Bundled, Error> {
    static BUNDLED: OnceLock<Option<Bundled>> = OnceLock::new();
    BUNDLED
        .get_or_init(|| serde_json::from_str(include_str!("bootstrap_catalogue.json")).ok())
        .as_ref()
        .ok_or_else(|| Error::Protocol("invalid packaged Skill read declarations".into()))
}

fn space(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

#[derive(Serialize)]
struct Record {
    id: i32,
    revision: i32,
    code: String,
    label: String,
    system: bool,
    enabled: bool,
    category_id: Option<i32>,
    category_label: Option<String>,
    created_at: String,
    updated_at: Option<String>,
}

#[derive(Serialize)]
struct Inspection {
    available: bool,
    valid: bool,
    validation_error: Option<String>,
    description: Option<String>,
    file_count: usize,
    total_size: u64,
}

#[derive(Serialize)]
pub struct CatalogueEntry {
    #[serde(flatten)]
    record: Record,
    #[serde(flatten)]
    inspection: Inspection,
}

#[derive(Serialize)]
pub struct Category {
    id: i32,
    label: String,
    skill_count: i64,
}

#[derive(Serialize)]
pub struct SkillAgent {
    id: i32,
    code: String,
    label: String,
    driver: String,
}

const GENERIC: &str = r#"
    SELECT skill.id, skill.revision, skill.code, skill.label, skill.system, skill.enabled,
        skill.category_id, category.label AS category_label,
        replace(to_char(skill.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS created_at,
        replace(to_char(skill.updated_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS updated_at
    FROM public.skills AS skill LEFT JOIN public.skill_categories AS category
        ON category.id=skill.category_id AND category.deleted_at IS NULL
    WHERE skill.owner_agent_id IS NULL AND skill.deleted_at IS NULL"#;

fn record(row: PgRow) -> Result<Record, Error> {
    let code: String = row.try_get("code")?;
    let code = crate::dbadmin::code(&code)
        .ok_or_else(|| Error::Protocol("invalid generic Skill code".to_owned()))?
        .to_owned();
    let label: String = row.try_get("label")?;
    Ok(Record {
        id: row.try_get("id")?,
        revision: row.try_get("revision")?,
        code,
        label: label.trim_matches(space).to_owned(),
        system: row.try_get("system")?,
        enabled: row.try_get("enabled")?,
        category_id: row.try_get("category_id")?,
        category_label: row.try_get("category_label")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

async fn find(connection: &mut PgConnection, id: i32) -> Result<Option<Record>, Error> {
    query::<Postgres>(&format!("{GENERIC} AND skill.id=$1"))
        .bind(id)
        .try_map(record)
        .fetch_optional(connection)
        .await
}

async fn filesystem<T: Send + 'static>(
    call: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|_| Error::Protocol("Skill catalogue read did not complete".into()))
}

pub async fn list(connection: &mut PgConnection) -> Result<Vec<CatalogueEntry>, Error> {
    let seed = bundled()?;
    let rows = query::<Postgres>(&format!("{GENERIC} ORDER BY skill.label,skill.code"))
        .try_map(record)
        .fetch_all(connection)
        .await?;
    filesystem(move || {
        rows.into_iter()
            .map(|record| CatalogueEntry {
                inspection: inspect(seed, &record.code, None),
                record,
            })
            .collect()
    })
    .await
}

pub async fn detail(
    connection: &mut PgConnection,
    id: i32,
) -> Result<Option<CatalogueEntry>, Error> {
    let seed = bundled()?;
    let Some(record) = find(connection, id).await? else {
        return Ok(None);
    };
    filesystem(move || {
        Some(CatalogueEntry {
            inspection: inspect(seed, &record.code, None),
            record,
        })
    })
    .await
}

pub async fn categories(connection: &mut PgConnection) -> Result<Vec<Category>, Error> {
    query::<Postgres>(
        "SELECT category.id,category.label,count(skill.id) AS skill_count FROM public.skill_categories AS category
        LEFT JOIN public.skills AS skill ON skill.category_id=category.id AND skill.deleted_at IS NULL
        WHERE category.deleted_at IS NULL GROUP BY category.id ORDER BY category.label",
    ).try_map(|row| {
        let label: String = row.try_get("label")?;
        Ok(Category { id: row.try_get("id")?, label: label.trim_matches(space).into(), skill_count: row.try_get("skill_count")? })
    }).fetch_all(connection).await
}

pub async fn agents(
    connection: &mut PgConnection,
    user: i32,
    codes: &[String],
) -> Result<Vec<SkillAgent>, Error> {
    // The administration picker is not dialogue visibility. Only the exact
    // selected role may extend a human's managed set beyond their own Agents.
    query::<Postgres>(
        "SELECT id,code,first_name,last_name,agent_driver FROM public.agents
        WHERE deleted_at IS NULL AND (user_id=$1 OR $2) AND agent_driver=ANY($3::text[])
        ORDER BY first_name,last_name",
    )
    .bind(user)
    .bind(codes.iter().any(|code| code == "AGENT_MANAGE_ALL"))
    .bind(&bundled()?.drivers)
    .try_map(|row| {
        let first: &str = row.try_get("first_name")?;
        let last: &str = row.try_get("last_name")?;
        Ok(SkillAgent {
            id: row.try_get("id")?,
            code: row.try_get("code")?,
            label: format!("{first} {last}").trim_matches(space).to_owned(),
            driver: row.try_get("agent_driver")?,
        })
    })
    .fetch_all(connection)
    .await
}

#[derive(Debug)]
pub enum ReadFault {
    NotFound(String),
    Invalid(String),
}

impl ReadFault {
    fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
    fn missing() -> Self {
        Self::NotFound(PACKAGE_MISSING.into())
    }

    fn message(self) -> String {
        match self {
            Self::NotFound(message) | Self::Invalid(message) => message,
        }
    }
}

#[derive(Serialize)]
pub struct SkillFile {
    path: String,
    name: String,
    size: u64,
    text: bool,
}

#[derive(Serialize)]
pub struct SkillContent {
    path: String,
    content: String,
    size: u64,
}

pub async fn files(
    connection: &mut PgConnection,
    id: i32,
) -> Result<Result<Vec<SkillFile>, ReadFault>, Error> {
    let seed = bundled()?;
    let Some(record) = find(connection, id).await? else {
        return Ok(Err(ReadFault::NotFound("Compétence introuvable".into())));
    };
    filesystem(move || match package(seed, &record.code, None) {
        Ok(root) => package_files(&root, true),
        Err(ReadFault::NotFound(_)) => Ok(Vec::new()),
        Err(error) => Err(error),
    })
    .await
}

pub async fn content(
    connection: &mut PgConnection,
    id: i32,
    relative: String,
) -> Result<Result<SkillContent, ReadFault>, Error> {
    let seed = bundled()?;
    let Some(record) = find(connection, id).await? else {
        return Ok(Err(ReadFault::NotFound("Compétence introuvable".into())));
    };
    filesystem(move || preview(seed, &record.code, None, relative)).await
}

fn preview(
    seed: &Bundled,
    code: &str,
    owner: Option<i32>,
    relative: String,
) -> Result<SkillContent, ReadFault> {
    let parts = safe_path(&relative)?;
    let missing = || ReadFault::NotFound(relative.clone());
    let root = package(seed, code, owner).map_err(|error| match error {
        ReadFault::NotFound(_) => missing(),
        other => other,
    })?;
    let (file, name) = open_file(root, &parts).map_err(|error| match error {
        ReadFault::NotFound(_) => missing(),
        other => other,
    })?;
    let size = regular_size(&file)?;
    if size > MAX_PREVIEW_BYTES {
        return Err(ReadFault::invalid(
            "Ce fichier est trop volumineux pour être affiché",
        ));
    }
    let bytes = read_bounded(file, size, MAX_PREVIEW_BYTES)?;
    if !is_text(name, &bytes[..bytes.len().min(4096)]) {
        return Err(ReadFault::invalid(
            "Ce fichier est binaire et doit être téléchargé",
        ));
    }
    let content = normalize_text(bytes)?;
    Ok(SkillContent {
        path: relative,
        size,
        content,
    })
}

fn from_fs(error: Errno) -> ReadFault {
    match error {
        Errno::NOENT | Errno::NOTDIR => ReadFault::missing(),
        Errno::LOOP => ReadFault::invalid(SYMLINK),
        _ => ReadFault::invalid("Le fichier de compétence ne peut pas être lu"),
    }
}

fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn package(seed: &Bundled, code: &str, owner: Option<i32>) -> Result<OwnedFd, ReadFault> {
    let base = if owner.is_none() && seed.skills.iter().any(|skill| skill.code == code) {
        SYSTEM_ROOT
    } else {
        VOLUME_ROOT
    };
    let root = open(base, directory_flags(), Mode::empty()).map_err(from_fs)?;
    let root = match owner {
        Some(owner) if owner > 0 => child_dir(&child_dir(&root, ".personal")?, &owner.to_string())?,
        Some(_) => return Err(ReadFault::missing()),
        None => root,
    };
    child_dir(&root, code)
}

fn child_type(root: &OwnedFd, name: &str) -> Result<(FileType, u64), ReadFault> {
    let stat = statat(root, name, AtFlags::SYMLINK_NOFOLLOW).map_err(from_fs)?;
    Ok((
        FileType::from_raw_mode(stat.st_mode),
        u64::try_from(stat.st_size).unwrap_or(0),
    ))
}

fn child_dir(root: &OwnedFd, name: &str) -> Result<OwnedFd, ReadFault> {
    match child_type(root, name)?.0 {
        FileType::Symlink => Err(ReadFault::invalid(SYMLINK)),
        FileType::Directory => {
            openat(root, name, directory_flags(), Mode::empty()).map_err(from_fs)
        }
        _ => Err(ReadFault::missing()),
    }
}

fn child_file(root: &OwnedFd, name: &str) -> Result<OwnedFd, ReadFault> {
    match child_type(root, name)?.0 {
        FileType::Symlink => Err(ReadFault::invalid(SYMLINK)),
        FileType::RegularFile => openat(
            root,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(from_fs),
        _ => Err(ReadFault::missing()),
    }
}

fn regular_size(file: &OwnedFd) -> Result<u64, ReadFault> {
    let stat = fstat(file).map_err(from_fs)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(ReadFault::missing());
    }
    u64::try_from(stat.st_size).map_err(|_| ReadFault::invalid("Taille de fichier invalide"))
}

fn read_bounded(file: OwnedFd, size: u64, limit: u64) -> Result<Vec<u8>, ReadFault> {
    if size > limit {
        return Err(ReadFault::invalid(
            "Ce fichier est trop volumineux pour être affiché",
        ));
    }
    let mut buffer = Vec::new();
    File::from(file)
        .take(limit + 1)
        .read_to_end(&mut buffer)
        .map_err(|_| ReadFault::invalid("Le fichier de compétence ne peut pas être lu"))?;
    if buffer.len() as u64 != size {
        return Err(ReadFault::invalid(
            "Le fichier de compétence a changé pendant sa lecture",
        ));
    }
    Ok(buffer)
}

fn normalize_text(bytes: Vec<u8>) -> Result<String, ReadFault> {
    let body = String::from_utf8(bytes)
        .map_err(|_| ReadFault::invalid("Le fichier de compétence n’est pas encodé en UTF-8"))?;
    Ok(body.replace("\r\n", "\n").replace('\r', "\n"))
}

fn safe_path(value: &str) -> Result<Vec<&str>, ReadFault> {
    if value.is_empty() || value.contains(['\\', '\0']) {
        return Err(ReadFault::invalid("Chemin de fichier invalide"));
    }
    let parts = value
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect::<Vec<_>>();
    if value.starts_with('/')
        || parts.is_empty()
        || parts.len() > MAX_DEPTH
        || parts.contains(&"..")
    {
        return Err(ReadFault::invalid(
            "Le chemin doit rester dans le répertoire de la compétence",
        ));
    }
    Ok(parts)
}

fn open_file<'a>(
    mut directory: OwnedFd,
    parts: &[&'a str],
) -> Result<(OwnedFd, &'a str), ReadFault> {
    let (&name, parents) = parts.split_last().ok_or_else(ReadFault::missing)?;
    for parent in parents {
        directory = child_dir(&directory, parent)?;
    }
    Ok((child_file(&directory, name)?, name))
}

const TEXT_EXTENSIONS: &[&str] = &[
    "css", "csv", "env", "html", "ini", "js", "json", "jsx", "md", "py", "rst", "sh", "sql",
    "toml", "ts", "tsx", "txt", "xml", "yaml", "yml",
];

fn known_text(filename: &str) -> bool {
    matches!(filename, "Dockerfile" | "Makefile")
        || Path::new(filename)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                TEXT_EXTENSIONS
                    .iter()
                    .any(|known| extension.eq_ignore_ascii_case(known))
            })
}

fn is_text(filename: &str, sample: &[u8]) -> bool {
    known_text(filename) || (!sample.contains(&0) && std::str::from_utf8(sample).is_ok())
}

fn classify(root: &OwnedFd, filename: &str) -> bool {
    if known_text(filename) {
        return true;
    }
    let Ok(file) = child_file(root, filename) else {
        return false;
    };
    let Ok(_) = regular_size(&file) else {
        return false;
    };
    let mut sample = Vec::new();
    File::from(file).take(4096).read_to_end(&mut sample).is_ok() && is_text(filename, &sample)
}

fn package_files(root: &OwnedFd, classify_text: bool) -> Result<Vec<SkillFile>, ReadFault> {
    fn collect(
        root: &OwnedFd,
        prefix: &str,
        depth: usize,
        visited: &mut usize,
        classify_text: bool,
        files: &mut Vec<SkillFile>,
    ) -> Result<(), ReadFault> {
        if depth > MAX_DEPTH {
            return Err(ReadFault::invalid(
                "Le répertoire de compétence dépasse la profondeur autorisée",
            ));
        }
        for entry in Dir::read_from(root).map_err(from_fs)? {
            let entry = entry.map_err(from_fs)?;
            let name = entry
                .file_name()
                .to_str()
                .map_err(|_| ReadFault::invalid("Nom de fichier de compétence invalide"))?;
            if matches!(name, "." | "..") {
                continue;
            }
            *visited += 1;
            if *visited > MAX_NODES {
                return Err(ReadFault::invalid(
                    "Le répertoire de compétence contient trop de fichiers",
                ));
            }
            let relative = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            let (kind, size) = child_type(root, name)?;
            match kind {
                FileType::Symlink => {
                    return Err(ReadFault::invalid(format!(
                        "Lien symbolique interdit : {relative}"
                    )));
                }
                FileType::Directory => collect(
                    &child_dir(root, name)?,
                    &relative,
                    depth + 1,
                    visited,
                    classify_text,
                    files,
                )?,
                FileType::RegularFile => {
                    if files.len() == MAX_FILES {
                        return Err(ReadFault::invalid(
                            "Le répertoire de compétence contient trop de fichiers",
                        ));
                    }
                    files.push(SkillFile {
                        path: relative,
                        name: name.into(),
                        size,
                        text: classify_text && classify(root, name),
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    collect(root, "", 0, &mut 0, classify_text, &mut files)?;
    files.sort_unstable_by(|a, b| Path::new(&a.path).cmp(Path::new(&b.path)));
    Ok(files)
}

fn inspect(seed: &Bundled, code: &str, owner: Option<i32>) -> Inspection {
    let mut inspection = Inspection {
        available: false,
        valid: false,
        validation_error: None,
        description: None,
        file_count: 0,
        total_size: 0,
    };
    let result = (|| {
        let root = package(seed, code, owner)?;
        inspection.available = true;
        let files = package_files(&root, false)?;
        inspection.file_count = files.len();
        inspection.total_size = files
            .iter()
            .fold(0_u64, |sum, file| sum.saturating_add(file.size));
        let markdown = child_file(&root, "SKILL.md").map_err(|error| match error {
            ReadFault::NotFound(_) => ReadFault::invalid(MARKDOWN_MISSING),
            other => other,
        })?;
        let size = regular_size(&markdown)?;
        let markdown = normalize_text(read_bounded(markdown, size, MAX_INSTALLED_BYTES)?)?;
        description(&markdown, code)
    })();
    match result {
        Ok(description) => {
            inspection.valid = true;
            inspection.description = Some(description);
        }
        Err(error) => inspection.validation_error = Some(error.message()),
    }
    inspection
}

fn scalar(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(value)) => value.trim_matches(space).to_owned(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Number(value)) if value.as_f64() != Some(0.0) => value.to_string(),
        _ => String::new(),
    }
}

fn slug(input: &str) -> String {
    let mut output = String::new();
    let mut next = false;
    for ch in input.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            if next && !output.is_empty() {
                output.push('-');
            }
            output.push(ch);
            next = false;
        } else {
            next = true;
        }
    }
    output
}

fn description(markdown: &str, code: &str) -> Result<String, ReadFault> {
    let mut parts = markdown.trim_start_matches('\u{feff}').lines();
    if parts
        .next()
        .is_none_or(|line| line.trim_matches(space) != "---")
    {
        return Err(ReadFault::invalid(
            "SKILL.md doit commencer par un frontmatter YAML délimité par ---",
        ));
    }
    let mut yaml = String::new();
    let mut closed = false;
    for line in parts {
        if line.trim_matches(space) == "---" {
            closed = true;
            break;
        }
        if yaml.len() + line.len() + 1 > MAX_FRONTMATTER_BYTES {
            return Err(ReadFault::invalid(
                "Frontmatter YAML de SKILL.md trop volumineux",
            ));
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    if !closed {
        return Err(ReadFault::invalid(
            "Le frontmatter YAML de SKILL.md n’est pas fermé",
        ));
    }
    // safe_load historically permits duplicate/merged keys. The parser is
    // bounded before decoding and does not include snippets in diagnostics.
    let rules = options! {
        budget: budget! { max_events: 4096, max_depth: 20, max_documents: 1, max_aliases: 32, max_anchors: 64 },
        duplicate_keys: DuplicateKeyPolicy::LastWins,
        merge_keys: MergeKeyPolicy::Merge,
        reject_unsupported_tags: true,
        with_snippet: false,
    };
    let data: Value = from_str_with_options(&yaml, rules)
        .map_err(|_| ReadFault::invalid("Frontmatter YAML invalide"))?;
    if !data.is_object() && !data.is_null() {
        return Err(ReadFault::invalid(
            "Le frontmatter de SKILL.md doit être un objet YAML",
        ));
    }
    let name = scalar(data.get("name"));
    if name.is_empty() {
        return Err(ReadFault::invalid(
            "Le frontmatter de SKILL.md doit contenir name",
        ));
    }
    let text = scalar(data.get("description"));
    if text.is_empty() {
        return Err(ReadFault::invalid(
            "Le frontmatter de SKILL.md doit contenir description",
        ));
    }
    let normalized = slug(&name);
    if crate::dbadmin::code(&normalized).is_none() {
        return Err(ReadFault::invalid(
            "Le code doit être un slug en minuscules composé de lettres, chiffres et tirets",
        ));
    }
    if normalized != code {
        return Err(ReadFault::invalid(format!(
            "Le name du frontmatter ({name}) ne correspond pas au code de la compétence ({code})"
        )));
    }
    Ok(text)
}
