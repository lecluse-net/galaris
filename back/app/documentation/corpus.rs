//! Only the shipped docs, plans and decisions are authoritative.

use std::{
    collections::HashMap,
    ffi::CStr,
    fmt,
    fs::{self, File, Metadata},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use regex::Regex;
use sha2::{Digest, Sha256};

const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CORPUS_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PASSAGES: usize = 20_000;
// In addition to the shipped source byte limit, bound the retained manifest
// (including dev stamps, empty files and repeated hierarchical headings).
const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
const PASSAGE_CHARS: usize = 6000;
const PACKAGED_ROOT: &str = "/opt/galaris-documentation";
const ALLOWED_ROOTS: &[&[&CStr]] = &[
    &[c"docs"],
    &[c"_bmad-output", c"decisions"],
    &[c"_bmad-output", c"initiative-galaris"],
    &[c"_bmad-output", c"backlog"],
];

static PAGE_TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^#\s+(.+)$").unwrap());

// Keep published URIs independent of the BMAD layout. Never expose build plans,
// internal notes or other workspace files through the documentation manifest.
fn publication_path(source: &str) -> Option<String> {
    let Some(relative) = source.strip_prefix("_bmad-output/") else {
        return Some(source.to_owned());
    };
    if relative.starts_with("decisions/") {
        return Some(format!("project/{relative}"));
    }
    let slug = match relative {
        "initiative-galaris/initiative-galaris.md" => {
            return Some("project/plans/README.md".into());
        }
        "initiative-galaris/agent-execution-v1/schema.json"
        | "initiative-galaris/agent-execution-v1/examples.json" => {
            return Some(relative.replacen("initiative-galaris/", "project/plans/", 1));
        }
        _ => {
            let name = relative.strip_suffix(".md")?;
            if let Some(ticket) = name.strip_prefix("initiative-galaris/tickets/") {
                let (folder, file) = ticket.split_once('/')?;
                if folder != file {
                    return None;
                }
                file.strip_prefix("epic-")?
            } else {
                name.strip_prefix("backlog/story-")
                    .or_else(|| name.strip_prefix("backlog/spike-"))?
            }
        }
    };
    if slug.is_empty()
        || !slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return None;
    }
    Some(format!("project/plans/{slug}.md"))
}

fn bmad_status(text: &str) -> Option<&str> {
    let (header, _) = text.strip_prefix("---\n")?.split_once("\n---\n")?;
    if !header.lines().any(|line| line == "documentation: true") {
        return None;
    }
    let status = header
        .lines()
        .find_map(|line| line.strip_prefix("status: "))?;
    matches!(
        status,
        "draft"
            | "ready-for-dev"
            | "in-progress"
            | "in-review"
            | "built"
            | "done"
            | "blocked"
            | "dropped"
    )
    .then_some(status)
}

#[derive(Debug)]
pub(crate) enum SourceError {
    Io(io::Error),
    Invalid(String),
    Missing,
}

impl fmt::Display for SourceError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(out, "Documentation source I/O: {error}"),
            Self::Invalid(message) => out.write_str(message),
            Self::Missing => out.write_str("Documentation source not found in the current corpus."),
        }
    }
}

impl std::error::Error for SourceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for SourceError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug)]
pub(crate) struct Page {
    pub path: String,
    pub title: String,
    pub language: String,
    pub domain: String,
    pub kind: &'static str,
    pub status: String,
    pub checksum: String,
    content: Arc<str>,
}

impl Page {
    pub fn uri(&self) -> String {
        let mut uri = String::from("galaris://documentation/");
        for byte in self.path.bytes() {
            if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
                uri.push(byte.into());
            } else {
                use fmt::Write;
                write!(uri, "%{byte:02X}").unwrap();
            }
        }
        uri
    }

    pub fn media_type(&self) -> &'static str {
        if self.path.ends_with(".json") {
            "application/json"
        } else if self.path.ends_with(".html") {
            "text/html"
        } else {
            "text/markdown"
        }
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn read(&self, offset: usize, max_chars: usize) -> &str {
        let first = byte_at(&self.content, offset);
        let tail = &self.content[first..];
        &tail[..byte_at(tail, max_chars.clamp(1, 100_000))]
    }
}

fn byte_at(text: &str, position: usize) -> usize {
    text.char_indices()
        .nth(position)
        .map_or(text.len(), |(byte, _)| byte)
}

#[derive(Debug)]
pub(super) struct Passage {
    pub fingerprint: String,
    pub page: usize,
    pub heading: String,
    pub start: usize,
    pub end: usize,
    bytes: std::ops::Range<usize>,
}

impl Passage {
    pub fn text<'a>(&self, page: &'a Page) -> &'a str {
        &page.content[self.bytes.clone()]
    }
}

#[derive(Debug)]
pub(crate) struct Corpus {
    pub revision: String,
    pub build_version: String,
    pub pages: Vec<Page>,
    pub(super) passages: Vec<Passage>,
}

impl Corpus {
    pub(super) fn retainable(&self) -> bool {
        if self.pages.len() > MAX_PASSAGES || self.passages.len() > MAX_PASSAGES {
            return false;
        }
        let mut bytes = self.build_version.capacity()
            .saturating_add(self.revision.capacity())
            .saturating_add(self.pages.capacity().saturating_mul(size_of::<Page>()))
            .saturating_add(self.passages.capacity().saturating_mul(size_of::<Passage>()));
        for page in &self.pages {
            // Count paths twice and allow for Arc and development stamp map
            // allocations. Original file bytes have a separate 64 MiB bound.
            bytes = bytes.saturating_add(256)
                .saturating_add(page.path.capacity().saturating_mul(2))
                .saturating_add(page.title.capacity())
                .saturating_add(page.language.capacity())
                .saturating_add(page.domain.capacity())
                .saturating_add(page.status.capacity())
                .saturating_add(page.checksum.capacity());
        }
        for passage in &self.passages {
            bytes = bytes.saturating_add(passage.heading.capacity())
                .saturating_add(passage.fingerprint.capacity());
        }
        bytes <= MAX_MANIFEST_BYTES
    }

    pub fn page_at(&self, path: &str) -> Result<&Page, SourceError> {
        // A manifest lookup, not a filesystem resolution of caller input.
        self.pages
            .binary_search_by(|page| page.path.as_str().cmp(path))
            .map(|index| &self.pages[index])
            .map_err(|_| SourceError::Missing)
    }

    pub fn passage_count(&self) -> usize {
        self.passages.len()
    }
}

pub(crate) fn load(root: Option<&Path>) -> Result<Corpus, SourceError> {
    load_root(
        root.unwrap_or_else(|| Path::new(PACKAGED_ROOT)),
        build_version()?,
    )
}

fn build_version() -> Result<String, SourceError> {
    match fs::read_to_string("/opt/galaris-version") {
        Ok(version) => Ok(version.trim().to_owned()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok("development".to_owned()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn load_root(root: &Path, version: String) -> Result<Corpus, SourceError> {
    let files = files_at(root, None)?;
    build(contents(files, None)?, version)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    change_time: (i64, i64),
    modified_time: (i64, i64),
    size: u64,
}

impl From<&Metadata> for Stamp {
    fn from(file: &Metadata) -> Self {
        Self {
            device: file.dev(),
            inode: file.ino(),
            change_time: (file.ctime(), file.ctime_nsec()),
            modified_time: (file.mtime(), file.mtime_nsec()),
            size: file.len(),
        }
    }
}

struct FileContent {
    path: String,
    stamp: Stamp,
    text: Option<String>,
}

pub(super) struct SavedSnapshot {
    corpus: Arc<Corpus>,
    files: HashMap<String, Stamp>,
}

pub(super) fn reload(
    root: Option<&Path>,
    saved: &mut Option<SavedSnapshot>,
) -> Result<Arc<Corpus>, SourceError> {
    let version = build_version()?;
    let files = files_at(
        root.unwrap_or_else(|| Path::new(PACKAGED_ROOT)),
        saved.as_ref().map(|snapshot| &snapshot.files),
    )?;
    if let Some(snapshot) = saved
        && snapshot.corpus.build_version == version
        && snapshot.files.len() == files.len()
        && files.iter().all(|file| file.text.is_none())
    {
        return Ok(snapshot.corpus.clone());
    }
    let previous = saved.as_ref().map(|snapshot| snapshot.corpus.as_ref());
    let stamps = files
        .iter()
        .map(|file| (file.path.clone(), file.stamp))
        .collect();
    let corpus = Arc::new(build(contents(files, previous)?, version)?);
    *saved = corpus.retainable().then(|| SavedSnapshot {
        corpus: corpus.clone(),
        files: stamps,
    });
    Ok(corpus)
}

fn contents(
    files: Vec<FileContent>,
    previous: Option<&Corpus>,
) -> Result<Vec<(String, Arc<str>)>, SourceError> {
    files
        .into_iter()
        .map(|file| {
            let text = match file.text {
                Some(text) => Arc::from(text),
                None => previous
                    .ok_or(SourceError::Missing)?
                    .page_at(&file.path)?
                    .content
                    .clone(),
            };
            Ok((file.path, text))
        })
        .collect()
}

fn files_at(
    root: &Path,
    previous: Option<&HashMap<String, Stamp>>,
) -> Result<Vec<FileContent>, SourceError> {
    const DIRECTORY: i32 = libc::O_DIRECTORY;
    let root = std::ffi::CString::new(root.as_os_str().as_bytes())
        .map_err(|_| SourceError::Invalid("Invalid documentation source root.".to_owned()))?;
    let Some(root) = open_at(libc::AT_FDCWD, &root, DIRECTORY)? else {
        return Err(SourceError::Missing);
    };
    let mut files = Vec::new();
    let mut size = 0;
    'allowed: for parts in ALLOWED_ROOTS {
        let mut directory = root.try_clone()?;
        let mut relative = PathBuf::new();
        for &part in *parts {
            let Some(child) = open_at(directory.as_raw_fd(), part, DIRECTORY)? else {
                continue 'allowed;
            };
            relative.push(part.to_str().unwrap());
            directory = child;
        }
        collect_sources(&directory, &relative, previous, &mut size, &mut files)?;
    }
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    if files.windows(2).any(|pair| pair[0].path == pair[1].path) {
        return Err(SourceError::Invalid(
            "Duplicate published documentation path.".to_owned(),
        ));
    }
    Ok(files)
}

fn open_at(fd: i32, name: &CStr, flags: i32) -> io::Result<Option<File>> {
    // O_NONBLOCK prevents waiting on a FIFO swapped in for a regular file. A
    // directory descriptor remains scoped even if the entry is renamed.
    let opened = unsafe {
        libc::openat(
            fd,
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if opened >= 0 {
        // SAFETY: the successful call returned a new owned descriptor.
        return Ok(Some(unsafe { File::from_raw_fd(opened) }));
    }
    let error = io::Error::last_os_error();
    if matches!(
        error.raw_os_error(),
        Some(libc::ELOOP | libc::ENOTDIR | libc::ENOENT)
    ) {
        Ok(None)
    } else {
        Err(error)
    }
}

fn collect_sources(
    directory: &File,
    relative: &Path,
    previous: Option<&HashMap<String, Stamp>>,
    size: &mut u64,
    output: &mut Vec<FileContent>,
) -> Result<(), SourceError> {
    for entry in fs::read_dir(format!("/proc/self/fd/{}", directory.as_raw_fd()))? {
        let entry = entry?;
        let name = entry.file_name();
        let kind = entry.file_type()?;
        let path = relative.join(&name);
        let name = std::ffi::CString::new(name.as_bytes()).expect("entry name cannot contain NUL");
        if kind.is_dir() {
            if let Some(child) = open_at(directory.as_raw_fd(), &name, libc::O_DIRECTORY)? {
                collect_sources(&child, &path, previous, size, output)?;
            }
        } else if kind.is_file()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ["md", "html", "json"]
                        .iter()
                        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
                })
            && let Some(file) = open_at(directory.as_raw_fd(), &name, 0)?
        {
            let source = path.to_str().ok_or_else(|| {
                SourceError::Invalid("Documentation source path is not UTF-8.".to_owned())
            })?;
            let Some(path) = publication_path(source) else {
                continue;
            };
            let metadata = file.metadata()?;
            if !metadata.is_file() {
                continue;
            }
            if metadata.len() > MAX_FILE_BYTES {
                return Err(SourceError::Invalid(
                    "A documentation source exceeds the file size limit.".to_owned(),
                ));
            }
            let stamp = Stamp::from(&metadata);
            *size += stamp.size;
            if *size > MAX_CORPUS_BYTES {
                return Err(SourceError::Invalid(
                    "The documentation corpus exceeds the size limit.".to_owned(),
                ));
            }
            let text = if previous.and_then(|files| files.get(&path)) == Some(&stamp) {
                None
            } else {
                let mut text = String::new();
                (&file).take(MAX_FILE_BYTES + 1).read_to_string(&mut text)?;
                if text.len() as u64 > MAX_FILE_BYTES {
                    return Err(SourceError::Invalid(
                        "A documentation source exceeds the file size limit.".to_owned(),
                    ));
                }
                if Stamp::from(&file.metadata()?) != stamp {
                    return Err(SourceError::Invalid(
                        "A documentation source changed during loading; read it again.".to_owned(),
                    ));
                }
                // Python's Path.read_text normalizes DOS and classic Mac newlines.
                let text = if text.contains('\r') {
                    text.replace("\r\n", "\n").replace('\r', "\n")
                } else {
                    text
                };
                if path.starts_with("project/plans/")
                    && path.ends_with(".md")
                    && bmad_status(&text).is_none()
                {
                    continue;
                }
                Some(text)
            };
            output.push(FileContent { path, stamp, text });
        }
    }
    Ok(())
}

fn build(files: Vec<(String, Arc<str>)>, version: String) -> Result<Corpus, SourceError> {
    if files.is_empty() {
        return Err(SourceError::Missing);
    }
    let mut passages = Vec::new();
    let mut pages = Vec::new();
    let mut digest = Sha256::new_with_prefix(b"documentation-corpus-v1");
    digest.update(version.as_bytes());
    for (path, content) in files {
        let parts = path.split('/').collect::<Vec<_>>();
        let filename = parts.last().expect("file path is not empty");
        let title = PAGE_TITLE.captures(&content).map_or_else(
            || (*filename).to_owned(),
            |capture| capture[1].trim().to_owned(),
        );
        let (kind, status) = if path.starts_with("project/plans/") {
            ("plan", bmad_status(&content).unwrap_or("design"))
        } else if path.starts_with("project/decisions/") {
            ("decision", "recorded")
        } else {
            ("documentation", "current")
        };
        let language = match parts.get(1) {
            Some(&"fr") => "fr",
            Some(&"en") => "en",
            _ => "und",
        }
        .to_owned();
        let domain = if parts.len() > 3 && parts[0] == "docs" {
            parts[2]
        } else {
            kind
        }
        .to_owned();
        let checksum = hex::encode(Sha256::digest(content.as_bytes()));
        digest.update(format!("\0{path}\0{status}\0{checksum}"));
        let page = Page {
            path,
            title,
            language,
            domain,
            kind,
            status: status.to_owned(),
            content,
            checksum,
        };
        sections(&page, pages.len(), &mut passages)?;
        pages.push(page);
    }
    Ok(Corpus {
        revision: hex::encode(digest.finalize()),
        build_version: version,
        pages,
        passages,
    })
}

fn sections(page: &Page, index: usize, passages: &mut Vec<Passage>) -> Result<(), SourceError> {
    // Frontmatter is metadata, not a Markdown heading or a search passage.
    // Keep offsets relative to the complete document returned by read().
    let mut body = page.content.as_ref();
    if page.kind == "plan"
        && page.path.ends_with(".md")
        && let Some((_, markdown)) = body.split_once("\n---\n")
    {
        body = markdown;
    }
    let base = page.content.len() - body.len();
    let mut boundaries = vec![(base, page.title.clone())];
    if page.path.ends_with(".md") {
        let mut events = Parser::new_ext(body, Options::empty()).into_offset_iter();
        let mut hierarchy = Vec::<(u8, String)>::new();
        while let Some((event, range)) = events.next() {
            let Event::Start(Tag::Heading { level, .. }) = event else {
                continue;
            };
            let level = level as u8;
            // MarkdownIt uses the original inline markup of the heading, not its
            // rendered/plain text. Preserve emphasis, code and link syntax.
            let mut inline_start = usize::MAX;
            let mut inline_end = 0;
            for (event, range) in events.by_ref() {
                if matches!(event, Event::End(TagEnd::Heading(_))) {
                    break;
                }
                inline_start = inline_start.min(range.start);
                inline_end = inline_end.max(range.end);
            }
            let inline = if inline_start < inline_end {
                body[inline_start..inline_end].trim()
            } else {
                ""
            };
            hierarchy.retain(|(depth, _)| *depth < level);
            hierarchy.push((level, inline.to_owned()));
            let heading = hierarchy
                .iter()
                .map(|(_, title)| title.as_str())
                .collect::<Vec<_>>()
                .join(" > ");
            // Nested heading tokens start after list/quote markers. Both native
            // and reference readers identify the containing source line.
            let start = base + body[..range.start].rfind('\n').map_or(0, |byte| byte + 1);
            if let Some((previous, title)) = boundaries.last_mut()
                && *previous == start
            {
                *title = heading;
            } else {
                boundaries.push((start, heading));
            }
        }
    }
    let offsets = page
        .content
        .char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(page.content.len()))
        .collect::<Vec<_>>();
    for (i, (start_byte, heading)) in boundaries.iter().enumerate() {
        let mut start = offsets
            .binary_search(start_byte)
            .expect("section starts at a character boundary");
        let stop = boundaries
            .get(i + 1)
            .map_or(offsets.len() - 1, |(byte, _)| {
                offsets
                    .binary_search(byte)
                    .expect("section ends at a character boundary")
            });
        while start < stop {
            let mut end = stop.min(start + PASSAGE_CHARS);
            if end < stop {
                let center = offsets[start + PASSAGE_CHARS / 2];
                if let Some(paragraph) = page.content[center..offsets[end]].rfind("\n\n") {
                    end = offsets.binary_search(&(center + paragraph + 2)).unwrap();
                }
            }
            let bytes = offsets[start]..offsets[end];
            let text = &page.content[bytes.clone()];
            if !text.trim().is_empty() {
                if passages.len() >= MAX_PASSAGES {
                    return Err(SourceError::Invalid(
                        "The documentation corpus exceeds the passage count limit.".to_owned(),
                    ));
                }
                let fingerprint = hex::encode(Sha256::digest(
                    format!(
                        "v1\0{}\0{}\0{}\0{}\0{}",
                        page.path, page.status, heading, start, text,
                    )
                    .as_bytes(),
                ));
                passages.push(Passage {
                    fingerprint,
                    page: index,
                    heading: heading.to_owned(),
                    start,
                    end,
                    bytes,
                });
            }
            start = end;
        }
    }
    Ok(())
}
