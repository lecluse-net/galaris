//! Read package files beneath an authorized catalogue identity.
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
};

use serde::Serialize;

pub(super) const MAX_FILE_COUNT: usize = 2_000;
const MAX_TREE_ENTRIES: usize = MAX_FILE_COUNT * 2;
const MAX_TEXT_PREVIEW_SIZE: u64 = 2 * 1024 * 1024;
pub(super) const MAX_UPLOAD: u64 = 50 * 1024 * 1024;
pub(super) const MAX_EXPANDED: u64 = 200 * 1024 * 1024;
const TEXT_EXTENSIONS: &[&str] = &[
    "css", "csv", "env", "html", "ini", "js", "json", "jsx", "md", "py", "rst", "sh", "sql",
    "toml", "ts", "tsx", "txt", "xml", "yaml", "yml",
];
const SYSTEM_CODES: &[&str] = &[
    "galaris",
    "galaris-lab",
    "galaris-knowledge",
    "galaris-plugin-development",
];

#[derive(Debug)]
pub(super) enum Error {
    Missing,
    Conflict(&'static str),
    Invalid(&'static str),
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.raw_os_error() {
            Some(libc::ENOENT | libc::ENOTDIR) => Self::Missing,
            Some(libc::ELOOP | libc::EXDEV) => {
                Self::Invalid("Les liens symboliques sont interdits")
            }
            _ => Self::Io(error),
        }
    }
}

#[derive(Clone)]
pub(super) struct Library {
    installed: PathBuf,
    bundled: PathBuf,
}

impl Default for Library {
    fn default() -> Self {
        fn path(setting: &str, fallback: &str) -> PathBuf {
            std::env::var_os(setting)
                .filter(|value| !value.is_empty())
                .map_or_else(|| PathBuf::from(fallback), PathBuf::from)
        }
        Self {
            installed: path("GALARIS_SKILLS_ROOT", "/data/skills"),
            bundled: path("GALARIS_SYSTEM_SKILLS_ROOT", "/opt/galaris/skills"),
        }
    }
}

pub(super) fn system(code: &str) -> bool {
    SYSTEM_CODES.contains(&code)
}

pub(super) fn valid_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 100
        && code.split('-').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|value| value.is_ascii_lowercase() || value.is_ascii_digit())
        })
}

pub(super) fn check_relative(path: &str) -> Result<(), Error> {
    if path.len() > 1024
        || path.contains(['\\', '\0'])
        || path
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return Err(Error::Invalid(
            "Le chemin doit rester dans le répertoire de la compétence",
        ));
    }
    Ok(())
}

/// A checked directory descriptor protects both intermediate path components and the leaf.
/// Nonblocking open prevents a replaced FIFO from stalling a reader before it is inspected.
fn open_beneath(root: &File, path: &str, directory: bool) -> Result<File, Error> {
    let path = CString::new(path).map_err(|_| Error::Invalid("Chemin de fichier invalide"))?;
    // SAFETY: open_how is a zero-initialized C ABI parameter block.
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_RDONLY
        | libc::O_CLOEXEC
        | libc::O_NONBLOCK
        | if directory { libc::O_DIRECTORY } else { 0 }) as u64;
    how.resolve = libc::RESOLVE_BENEATH
        | libc::RESOLVE_NO_SYMLINKS
        | libc::RESOLVE_NO_MAGICLINKS
        | libc::RESOLVE_NO_XDEV;
    // SAFETY: the name and parameter block remain valid for the duration of the system call.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            root.as_raw_fd(),
            path.as_ptr(),
            &how,
            std::mem::size_of::<libc::open_how>(),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: successful openat2 returns a new file descriptor uniquely owned by the result.
    let file = unsafe { File::from_raw_fd(fd as i32) };
    if !directory && !file.metadata()?.is_file() {
        return Err(Error::Invalid("Le fichier doit être un fichier ordinaire"));
    }
    Ok(file)
}

#[derive(Debug, Serialize)]
pub(super) struct Entry {
    pub path: String,
    name: String,
    pub size: u64,
    pub text: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct Content {
    path: String,
    pub content: String,
    pub size: usize,
}

pub(super) struct Package(File);

#[derive(Serialize)]
pub(super) struct Inspection {
    pub available: bool,
    pub valid: bool,
    pub validation_error: Option<&'static str>,
    pub description: Option<String>,
    pub file_count: usize,
    pub total_size: u64,
}

fn text(file: &File, path: &str) -> Result<bool, Error> {
    let extension = Path::new(path).extension().and_then(|value| value.to_str());
    let name = path.rsplit('/').next().unwrap_or_default();
    if extension.is_some_and(|ext| TEXT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        || matches!(name, "Dockerfile" | "Makefile" | ".env")
    {
        return Ok(true);
    }
    let mut sample = Vec::new();
    file.take(4096).read_to_end(&mut sample)?;
    Ok(!sample.contains(&0) && std::str::from_utf8(&sample).is_ok())
}

impl Library {
    #[cfg(test)]
    pub(super) fn synthetic(installed: PathBuf) -> Self {
        Self {
            bundled: installed.join("bundled"),
            installed,
        }
    }

    pub(super) fn installed_directories(&self) -> Result<Vec<String>, Error> {
        let library = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.installed)
        {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        match open_beneath(&library, ".staging/releases", true) {
            Ok(pending) => {
                if fs::read_dir(format!("/proc/self/fd/{}", pending.as_raw_fd()))?
                    .next()
                    .is_some()
                {
                    return Err(Error::Conflict(
                        "Une opération historique de compétence attend sa reprise",
                    ));
                }
            }
            Err(Error::Missing) => (),
            Err(error) => return Err(error),
        }
        let mut names = Vec::new();
        for result in fs::read_dir(format!("/proc/self/fd/{}", library.as_raw_fd()))? {
            let entry = result?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| Error::Invalid("Nom de répertoire invalide"))?;
            if !name.starts_with('.') {
                names.push(name);
            }
        }
        names.sort_unstable();
        Ok(names)
    }

    pub(super) fn package(&self, code: &str, owner: Option<i32>) -> Result<Package, Error> {
        if !valid_code(code) || owner.is_some_and(|id| id <= 0) {
            return Err(Error::Invalid("Identité de compétence invalide"));
        }
        let root = if owner.is_none() && system(code) {
            &self.bundled
        } else {
            &self.installed
        };
        let root = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(root)?;
        let relative = match owner {
            Some(owner) => format!(".personal/{owner}/{code}"),
            None => code.to_owned(),
        };
        open_beneath(&root, &relative, true).map(Package)
    }

    pub(super) fn inspect(&self, code: &str, owner: Option<i32>) -> Inspection {
        let mut result = Inspection {
            available: false,
            valid: false,
            validation_error: None,
            description: None,
            file_count: 0,
            total_size: 0,
        };
        let outcome = (|| {
            let package = self.package(code, owner)?;
            result.available = true;
            let entries = package.list()?;
            result.file_count = entries.len();
            result.total_size = entries
                .iter()
                .fold(0_u64, |sum, entry| sum.saturating_add(entry.size));
            let markdown = package
                .read_limit("SKILL.md", MAX_UPLOAD)
                .map_err(|error| {
                    if matches!(error, Error::Missing) {
                        Error::Invalid("Le répertoire ne contient pas de fichier SKILL.md")
                    } else {
                        error
                    }
                })?;
            let markdown = std::str::from_utf8(&markdown)
                .map_err(|_| Error::Invalid("SKILL.md doit être encodé en UTF-8"))?;
            let (_, description) = super::metadata::from_markdown(markdown, Some(code))?;
            result.description = Some(description);
            Ok::<_, Error>(())
        })();
        match outcome {
            Ok(()) => result.valid = true,
            Err(Error::Missing) => result.validation_error = Some("Répertoire absent"),
            Err(Error::Invalid(message) | Error::Conflict(message)) => {
                result.validation_error = Some(message)
            }
            Err(Error::Io(_)) => {
                result.validation_error = Some("La compétence ne peut pas être lue")
            }
        }
        result
    }
}

impl Package {
    pub(super) fn open_file(&self, path: &str) -> Result<File, Error> {
        check_relative(path)?;
        open_beneath(&self.0, path, false)
    }

    pub(super) fn list(&self) -> Result<Vec<Entry>, Error> {
        let mut files = Vec::new();
        let mut directories = vec![String::new()];
        let mut seen = 0;
        while let Some(parent) = directories.pop() {
            let directory = if parent.is_empty() {
                self.0.try_clone()?
            } else {
                open_beneath(&self.0, &parent, true)?
            };
            // Read only the pinned directory. All child opens still use openat2 from
            // the package root, so a replacement cannot redirect them outside it.
            for entry in fs::read_dir(format!("/proc/self/fd/{}", directory.as_raw_fd()))? {
                let entry = entry?;
                seen += 1;
                if seen > MAX_TREE_ENTRIES {
                    return Err(Error::Invalid("La compétence contient trop de fichiers"));
                }
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| Error::Invalid("Nom de fichier invalide"))?;
                let relative = if parent.is_empty() {
                    name.clone()
                } else {
                    format!("{parent}/{name}")
                };
                check_relative(&relative)?;
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    directories.push(relative);
                } else if kind.is_file() {
                    let file = open_beneath(&self.0, &relative, false)?;
                    let is_text = text(&file, &relative)?;
                    files.push(Entry {
                        path: relative,
                        name,
                        size: file.metadata()?.len(),
                        text: is_text,
                    });
                    if files.len() > MAX_FILE_COUNT {
                        return Err(Error::Invalid("La compétence contient trop de fichiers"));
                    }
                } else {
                    return Err(Error::Invalid(
                        "Seuls les fichiers et répertoires ordinaires sont autorisés",
                    ));
                }
            }
        }
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    pub(super) fn read_text(&self, path: &str) -> Result<Content, Error> {
        let bytes = self.read_limit(path, MAX_TEXT_PREVIEW_SIZE)?;
        let size = bytes.len();
        if bytes.contains(&0) {
            return Err(Error::Invalid(
                "Ce fichier est binaire et doit être téléchargé",
            ));
        }
        let content = String::from_utf8(bytes)
            .map_err(|_| Error::Invalid("Ce fichier est binaire et doit être téléchargé"))?;
        // Match Python's universal newlines without changing the stored package bytes.
        let content = content.replace("\r\n", "\n").replace('\r', "\n");
        Ok(Content {
            path: path.to_owned(),
            content,
            size,
        })
    }

    pub(super) fn read_limit(&self, path: &str, limit: u64) -> Result<Vec<u8>, Error> {
        let file = self.open_file(path)?;
        if file.metadata()?.len() > limit {
            return Err(Error::Invalid(
                "Ce fichier est trop volumineux pour être affiché",
            ));
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(Error::Invalid(
                "Ce fichier est trop volumineux pour être affiché",
            ));
        }
        Ok(bytes)
    }
}

mod changes;
pub(super) use changes::Change;
pub(super) mod ownership;

#[cfg(test)]
pub(super) mod tests;
