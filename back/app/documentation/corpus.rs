//! Immutable source manifest with the historical checksums and text ranges.

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::{fs::OpenOptionsExt, io::AsRawFd},
    path::{Path, PathBuf},
    sync::OnceLock,
};

use markdown_it::{
    MarkdownIt,
    parser::inline::{InlineRoot, builtin::InlineParserRule},
    plugins::cmark::block::{heading::ATXHeading, lheading::SetextHeader},
};
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::{Error, invalid, unicode::space};

pub const DISTRIBUTION_ROOT: &str = "/opt/galaris-documentation";
const VERSION_FILE: &str = "/opt/galaris-version";
const TREES: [&str; 3] = ["docs", "project/decisions", "project/plans"];
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CORPUS_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PASSAGES: usize = 20_000;
const PASSAGE_CHARS: usize = 6000;

#[derive(Debug)]
pub struct Page {
    pub path: String,
    pub title: String,
    pub language: String,
    pub domain: String,
    pub kind: &'static str,
    pub status: String,
    pub content: String,
    pub checksum: String,
}

impl Page {
    pub fn uri(&self) -> String {
        let mut uri = String::from("galaris://documentation/");
        for byte in self.path.bytes() {
            if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
                uri.push(char::from(byte));
            } else {
                use std::fmt::Write as _;
                let _ = write!(uri, "%{byte:02X}");
            }
        }
        uri
    }

    pub fn text_range(&self, offset: usize, maximum: usize) -> &str {
        let start = self
            .content
            .char_indices()
            .nth(offset)
            .map_or(self.content.len(), |(byte, _)| byte);
        let remaining = &self.content[start..];
        let end = remaining
            .char_indices()
            .nth(maximum)
            .map_or(remaining.len(), |(byte, _)| byte);
        &remaining[..end]
    }
}

#[derive(Debug)]
pub struct Passage {
    pub fingerprint: String,
    pub page: usize,
    pub heading: String,
    pub start: usize,
    pub end: usize,
    start_byte: usize,
    end_byte: usize,
}

impl Passage {
    pub fn text<'a>(&self, corpus: &'a Corpus) -> &'a str {
        &corpus.pages[self.page].content[self.start_byte..self.end_byte]
    }

    pub(crate) fn index_title(&self, corpus: &Corpus) -> String {
        let page = &corpus.pages[self.page];
        format!("{}\n{}\n{}", page.title, self.heading, page.path)
    }
}

#[derive(Debug)]
pub struct Corpus {
    pub revision: String,
    pub build_version: String,
    pub pages: Vec<Page>,
    pub passages: Vec<Passage>,
}

impl Corpus {
    pub fn page_at(&self, path: &str) -> Option<&Page> {
        self.pages.iter().find(|page| page.path == path)
    }
}

pub(crate) fn sha(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

pub(crate) fn identities<'a>(pages: impl IntoIterator<Item = &'a Page>, digest: &mut Sha256) {
    for page in pages {
        digest.update(format!("\0{}\0{}\0{}", page.path, page.status, page.checksum).as_bytes());
    }
}

fn source_error(error: std::io::Error) -> Error {
    invalid(format!(
        "Cannot read shipped documentation source: {}",
        error.kind()
    ))
}

fn directory(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

// Keep traversal rooted in an open directory descriptor. Neither a shipped
// symlink nor one substituted during a refresh can import host files.
fn held(directory: &File, name: &Path) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(name)
}

struct Sources {
    content: Vec<(PathBuf, String)>,
    bytes: u64,
}

impl Sources {
    fn tree(&mut self, root: &File, name: &str) -> Result<(), Error> {
        let mut descriptor = root.try_clone().map_err(source_error)?;
        for part in name.split('/') {
            descriptor = match directory(&held(&descriptor, Path::new(part))) {
                Ok(directory) => directory,
                Err(error)
                    if matches!(
                        error.raw_os_error(),
                        Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)
                    ) =>
                {
                    return Ok(());
                }
                Err(error) => return Err(source_error(error)),
            };
        }
        self.visit(&descriptor, Path::new(name), 0)
    }

    fn visit(&mut self, descriptor: &File, parent: &Path, depth: usize) -> Result<(), Error> {
        // The container kernel also bounds the depth, but our open directory
        // descriptors and call stack have a smaller practical limit.
        if depth > 64 {
            return Err(invalid(
                "The shipped documentation hierarchy exceeds the depth limit.",
            ));
        }
        for entry in fs::read_dir(held(descriptor, Path::new("."))).map_err(source_error)? {
            let entry = entry.map_err(source_error)?;
            let name = entry.file_name();
            let kind = entry.file_type().map_err(source_error)?;
            let location = held(descriptor, Path::new(&name));
            let relative = parent.join(&name);
            if kind.is_dir() {
                self.visit(
                    &directory(&location).map_err(source_error)?,
                    &relative,
                    depth + 1,
                )?;
                continue;
            }
            if !kind.is_file()
                || !relative
                    .extension()
                    .and_then(|outer| outer.to_str())
                    .is_some_and(|ext| {
                        ["md", "json", "html"]
                            .iter()
                            .any(|known| ext.eq_ignore_ascii_case(known))
                    })
            {
                continue;
            }
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(location)
                .map_err(source_error)?;
            let metadata = file.metadata().map_err(source_error)?;
            if !metadata.is_file() {
                return Err(invalid(
                    "A shipped documentation source changed during collection.",
                ));
            }
            if metadata.len() > MAX_FILE_BYTES {
                return Err(invalid(
                    "A documentation source exceeds the file size limit.",
                ));
            }
            if self.bytes.saturating_add(metadata.len()) > MAX_CORPUS_BYTES {
                return Err(invalid("The documentation corpus exceeds the size limit."));
            }
            let mut raw = Vec::new();
            file.take(MAX_FILE_BYTES.min(MAX_CORPUS_BYTES - self.bytes) + 1)
                .read_to_end(&mut raw)
                .map_err(source_error)?;
            if raw.len() as u64 != metadata.len() {
                return Err(invalid(
                    "A shipped documentation source changed during collection.",
                ));
            }
            self.bytes += raw.len() as u64;
            let text = String::from_utf8(raw)
                .map_err(|_| invalid("A documentation source is not UTF-8."))?;
            if text.contains('\0') {
                return Err(invalid("A documentation source contains a null character."));
            }
            // Python's read_text uses universal newline handling before hashing.
            self.content
                .push((relative, text.replace("\r\n", "\n").replace('\r', "\n")));
        }
        Ok(())
    }
}

fn build_version() -> Result<String, Error> {
    match fs::read_to_string(VERSION_FILE) {
        Ok(value) => Ok(value.trim_matches(space).to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok("development".into()),
        Err(error) => Err(source_error(error)),
    }
}

pub fn load_corpus(root: &Path) -> Result<Corpus, Error> {
    load(root, build_version()?)
}

fn load(root: &Path, build_version: String) -> Result<Corpus, Error> {
    let root = directory(root).map_err(source_error)?;
    let mut sources = Sources {
        content: Vec::new(),
        bytes: 0,
    };
    for tree in TREES {
        sources.tree(&root, tree)?;
    }
    let mut contents = sources.content;
    if contents.is_empty() {
        return Err(invalid(
            "The shipped Galaris documentation corpus is unavailable.",
        ));
    }
    contents.sort_by(|(left, _), (right, _)| left.cmp(right));
    let plan = contents
        .iter()
        .find(|(path, _)| path == Path::new("project/plans/README.md"))
        .map_or("", |(_, text)| text.as_str());
    static STATUS: OnceLock<Regex> = OnceLock::new();
    let statuses: HashMap<String, String> = STATUS
        .get_or_init(|| {
            Regex::new(r"\]\(([^)]+\.md)\)\s*\|\s*`([^`]+)`").expect("fixed plan status expression")
        })
        .captures_iter(plan)
        .map(|captures| (captures[1].to_owned(), captures[2].to_owned()))
        .collect();
    let pages = contents
        .into_iter()
        .map(|(path, text)| page(path, text, &statuses))
        .collect::<Result<Vec<_>, _>>()?;
    let mut digest = Sha256::new();
    digest.update(b"documentation-corpus-v1");
    digest.update(build_version.as_bytes());
    identities(&pages, &mut digest);
    let mut parser = MarkdownIt::new();
    markdown_it::plugins::cmark::add(&mut parser);
    markdown_it::plugins::html::add(&mut parser);
    // The historical index uses raw Markdown inline token content for headings.
    parser.remove_rule::<InlineParserRule>();
    let mut passages = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        sections(&parser, page, index, &mut passages)?;
    }
    Ok(Corpus {
        revision: format!("{:x}", digest.finalize()),
        build_version,
        pages,
        passages,
    })
}

fn page(path: PathBuf, content: String, statuses: &HashMap<String, String>) -> Result<Page, Error> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("A documentation source has a non-UTF-8 path."))?;
    let path = path
        .to_str()
        .ok_or_else(|| invalid("A documentation source has a non-UTF-8 path."))?;
    static TITLE: OnceLock<Regex> = OnceLock::new();
    let title = TITLE
        .get_or_init(|| {
            Regex::new(r"(?m)^#[\s\x1c-\x1f]+(.+)$").expect("fixed document title expression")
        })
        .captures(&content)
        .map_or(name, |capture| {
            capture.get(1).unwrap().as_str().trim_matches(space)
        });
    let parts: Vec<_> = path.split('/').collect();
    let kind = if path.starts_with("project/plans/") {
        "plan"
    } else if path.starts_with("project/decisions/") {
        "decision"
    } else {
        "documentation"
    };
    let status = match kind {
        "plan" => statuses.get(name).map_or("design", String::as_str),
        "decision" => "recorded",
        _ => "current",
    };
    let language = parts
        .get(1)
        .copied()
        .filter(|language| matches!(*language, "fr" | "en"))
        .unwrap_or("und");
    let domain = if parts.len() > 3 && parts[0] == "docs" {
        parts[2]
    } else {
        kind
    };
    Ok(Page {
        path: path.into(),
        title: title.into(),
        language: language.into(),
        domain: domain.into(),
        kind,
        status: status.into(),
        checksum: sha(&content),
        content,
    })
}

fn sections(
    parser: &MarkdownIt,
    page: &Page,
    page_index: usize,
    passages: &mut Vec<Passage>,
) -> Result<(), Error> {
    let content = &page.content;
    let mut bytes: Vec<_> = content.char_indices().map(|(byte, _)| byte).collect();
    bytes.push(content.len());
    let mut boundaries = vec![(0, page.title.clone())];
    if page.path.ends_with(".md") {
        let mut markdown_lines = vec![0];
        let mut python_lines = vec![0];
        for (index, (byte, ch)) in content.char_indices().enumerate() {
            if ch == '\n' {
                markdown_lines.push(byte + 1);
            }
            if matches!(
                ch,
                '\n' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
            ) {
                python_lines.push(index + 1);
            }
        }
        let document = parser.parse(content);
        let mut hierarchy = Vec::<(u8, String)>::new();
        document.walk(|node, _| {
            let level = node
                .cast::<ATXHeading>()
                .map(|heading| heading.level)
                .or_else(|| node.cast::<SetextHeader>().map(|heading| heading.level));
            let Some((level, location)) = level.zip(node.srcmap) else {
                return;
            };
            let Some(inline) = node
                .children
                .first()
                .and_then(|child| child.cast::<InlineRoot>())
            else {
                return;
            };
            let (byte, _) = location.get_byte_offsets();
            let line = markdown_lines
                .partition_point(|start| *start <= byte)
                .saturating_sub(1);
            let start = python_lines[line];
            hierarchy.retain(|(depth, _)| *depth < level);
            hierarchy.push((level, inline.content.trim_matches(space).to_owned()));
            let heading = hierarchy
                .iter()
                .map(|(_, title)| title.as_str())
                .collect::<Vec<_>>()
                .join(" > ");
            if boundaries
                .last()
                .is_some_and(|(previous, _)| *previous == start)
            {
                boundaries.pop();
            }
            boundaries.push((start, heading));
        });
    }
    for (index, (mut start, heading)) in boundaries.iter().cloned().enumerate() {
        let stop = boundaries
            .get(index + 1)
            .map_or(bytes.len() - 1, |(position, _)| *position);
        while start < stop {
            let mut end = stop.min(start + PASSAGE_CHARS);
            if end < stop {
                let midpoint = bytes[start + PASSAGE_CHARS / 2];
                if let Some(relative) = content[midpoint..bytes[end]].rfind("\n\n") {
                    end = bytes
                        .binary_search(&(midpoint + relative + 2))
                        .expect("paragraph boundary starts on a character");
                }
            }
            let text = &content[bytes[start]..bytes[end]];
            if !text.trim_matches(space).is_empty() {
                if passages.len() == MAX_PASSAGES {
                    return Err(invalid(
                        "The documentation corpus exceeds the passage count limit.",
                    ));
                }
                let fingerprint = sha(&format!(
                    "v1\0{}\0{}\0{heading}\0{start}\0{text}",
                    page.path, page.status
                ));
                passages.push(Passage {
                    fingerprint,
                    page: page_index,
                    heading: heading.clone(),
                    start,
                    end,
                    start_byte: bytes[start],
                    end_byte: bytes[end],
                });
            }
            start = end;
        }
    }
    Ok(())
}
