//! Read-only HTTP resources declared by a signed file-sharing contribution.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, Write},
    time::Duration,
};

use galaris_runtime_protocol::{http_transport, receive, send};
use reqwest::{Client, Method, Response, StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use serde_json::json;

const MAX_FILES: usize = 256;
const MAX_PATH_BYTES: usize = 512;
const MAX_PATH_DEPTH: usize = 32;
const MAX_ENTRIES: usize = 500;
const CHUNK_BYTES: usize = 64 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case", deny_unknown_fields)]
enum Definition {
    HttpFiles { files: Vec<String> },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Request {
    Validate {
        definition: String,
    },
    Execute {
        definition: String,
        base_url: String,
        token: String,
        operation: Operation,
    },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Operation {
    Info {
        path: String,
    },
    List {
        path: String,
        recursive: bool,
        limit: usize,
        cursor: Option<String>,
    },
    Download {
        path: String,
        max_bytes: u64,
    },
}

#[derive(Serialize)]
pub struct Entry {
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub mime_type: String,
    pub etag: Option<String>,
}

impl Entry {
    fn new(path: &str, is_dir: bool) -> Self {
        Self {
            path: path.to_owned(),
            is_dir,
            size: None,
            mime_type: "application/octet-stream".to_owned(),
            etag: None,
        }
    }

    fn file(path: &str, response: &Response) -> Self {
        // For HEAD, the wire Content-Length is the length of the corresponding GET.
        let headers = response.headers();
        let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
        Self {
            size: text(header::CONTENT_LENGTH).and_then(|value| value.parse().ok()),
            mime_type: text(header::CONTENT_TYPE)
                .and_then(|value| value.split(';').next())
                .filter(|value| !value.is_empty())
                .unwrap_or("application/octet-stream")
                .to_owned(),
            etag: text(header::ETAG).map(str::to_owned),
            ..Self::new(path, false)
        }
    }
}

#[derive(Serialize)]
pub struct Listing {
    pub path: String,
    pub entries: Vec<Entry>,
    pub truncated: bool,
    pub next_cursor: Option<String>,
}

struct Catalogue {
    files: BTreeSet<String>,
    directories: BTreeMap<String, String>,
}

fn valid_segment(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..")
        && segment.trim() == segment
        && !segment
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | '%'))
}

impl Catalogue {
    fn parse(definition: &str) -> Result<Self, &'static str> {
        let Definition::HttpFiles { files } =
            serde_json::from_str(definition).map_err(|_| "invalid file provider definition")?;
        if files.is_empty() || files.len() > MAX_FILES {
            return Err("invalid number of declared files");
        }
        let mut directories = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for path in files {
            if path.len() > MAX_PATH_BYTES
                || path.split('/').count() > MAX_PATH_DEPTH
                || !path.split('/').all(valid_segment)
                || !seen.insert(path.clone())
            {
                return Err("invalid or duplicate declared file path");
            }
            directories
                .entry(String::new())
                .or_insert_with(|| path.clone());
            for (separator, _) in path.match_indices('/') {
                directories
                    .entry(path[..separator].to_owned())
                    .or_insert_with(|| path.clone());
            }
        }
        if seen.iter().any(|file| directories.contains_key(file)) {
            return Err("file path is also a directory");
        }
        Ok(Self {
            files: seen,
            directories,
        })
    }

    fn entries(&self, path: &str, recursive: bool) -> impl Iterator<Item = Entry> {
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{path}/")
        };
        let mut entries = self
            .directories
            .keys()
            .map(|name| (name, true))
            .chain(self.files.iter().map(|name| (name, false)))
            .filter(|(name, _)| {
                name.strip_prefix(&prefix).is_some_and(|suffix| {
                    !suffix.is_empty() && (recursive || !suffix.contains('/'))
                })
            })
            .collect::<Vec<_>>();
        entries.sort_unstable_by_key(|(name, _)| *name);
        entries
            .into_iter()
            .map(|(name, directory)| Entry::new(name, directory))
    }
}

#[derive(Debug)]
pub enum Failure {
    NotFound,
    NotDirectory,
    Rejected,
    InvalidCursor,
    TooLarge,
    Upstream,
}

impl Failure {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::NotDirectory => "not_directory",
            Self::Rejected => "rejected",
            Self::InvalidCursor => "invalid_cursor",
            Self::TooLarge => "too_large",
            Self::Upstream => "upstream",
        }
    }
}

struct Connection {
    root: Url,
    client: Client,
    token: String,
}

impl Connection {
    fn new(base_url: &str, token: String) -> Result<Self, Failure> {
        let root = http_transport::endpoint(base_url).map_err(|_| Failure::Rejected)?;
        if root.query().is_some() || token.is_empty() {
            return Err(Failure::Rejected);
        }
        let client = http_transport::client_builder()
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|_| Failure::Upstream)?;
        Ok(Self {
            root,
            client,
            token,
        })
    }

    async fn request(&self, method: Method, path: &str) -> Result<Response, Failure> {
        let mut url = self.root.clone();
        url.path_segments_mut()
            .map_err(|_| Failure::Rejected)?
            .pop_if_empty()
            .extend(path.split('/'));
        let response = self
            .client
            .request(method, url)
            .bearer_auth(&self.token)
            .header(header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|_| Failure::Upstream)?;
        match response.status() {
            StatusCode::OK
                if response
                    .headers()
                    .get_all(header::CONTENT_ENCODING)
                    .iter()
                    .all(|value| value.as_bytes().eq_ignore_ascii_case(b"identity")) =>
            {
                Ok(response)
            }
            StatusCode::NOT_FOUND => Err(Failure::NotFound),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Failure::Rejected),
            _ => Err(Failure::Upstream),
        }
    }
}

/// Qualify only the signed manifest data. Installation and restoration do not contact providers.
pub fn validate(definition: &str) -> Result<(), &'static str> {
    Catalogue::parse(definition).map(drop)
}

pub struct HttpFiles {
    catalogue: Catalogue,
    connection: Connection,
}

pub struct Download {
    response: Response,
    remaining: u64,
}

impl Download {
    pub async fn chunk(&mut self) -> Result<Option<impl AsRef<[u8]>>, Failure> {
        let bytes = self.response.chunk().await.map_err(|_| Failure::Upstream)?;
        if let Some(bytes) = &bytes {
            self.remaining = self
                .remaining
                .checked_sub(bytes.len() as u64)
                .ok_or(Failure::TooLarge)?;
        }
        Ok(bytes)
    }
}

impl HttpFiles {
    pub fn new(definition: &str, base_url: &str, token: String) -> Result<Self, Failure> {
        let catalogue = Catalogue::parse(definition).map_err(|_| Failure::Rejected)?;
        let connection = Connection::new(base_url, token)?;
        Ok(Self {
            catalogue,
            connection,
        })
    }

    pub async fn info(&self, path: &str) -> Result<Entry, Failure> {
        let path = path.trim_matches('/');
        if let Some(first) = self.catalogue.directories.get(path) {
            self.connection.request(Method::HEAD, first).await?;
            Ok(Entry::new(path, true))
        } else if self.catalogue.files.contains(path) {
            let response = self.connection.request(Method::HEAD, path).await?;
            Ok(Entry::file(path, &response))
        } else {
            Err(Failure::NotFound)
        }
    }

    pub async fn list(
        &self,
        path: &str,
        recursive: bool,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<Listing, Failure> {
        let path = path.trim_matches('/');
        let offset = cursor
            .map_or(Some(0), |value| {
                value
                    .parse::<usize>()
                    .ok()
                    .filter(|offset| *offset <= MAX_FILES * MAX_PATH_DEPTH)
            })
            .ok_or(Failure::InvalidCursor)?;
        let first = self
            .catalogue
            .directories
            .get(path)
            .ok_or(Failure::NotDirectory)?;
        self.connection.request(Method::HEAD, first).await?;
        let limit = limit.clamp(1, MAX_ENTRIES);
        let mut entries = self
            .catalogue
            .entries(path, recursive)
            .skip(offset)
            .take(limit + 1)
            .collect::<Vec<_>>();
        let truncated = entries.len() > limit;
        entries.truncate(limit);
        Ok(Listing {
            path: if path.is_empty() {
                "/".to_owned()
            } else {
                path.to_owned()
            },
            entries,
            truncated,
            next_cursor: truncated.then(|| (offset + limit).to_string()),
        })
    }

    pub async fn download(&self, path: &str, max_bytes: u64) -> Result<Download, Failure> {
        let path = path.trim_matches('/');
        if !self.catalogue.files.contains(path) {
            return Err(Failure::NotFound);
        }
        if max_bytes == 0 {
            return Err(Failure::TooLarge);
        }
        let remaining = max_bytes.min(MAX_DOWNLOAD_BYTES);
        let response = self.connection.request(Method::GET, path).await?;
        if response
            .content_length()
            .is_some_and(|length| length > remaining)
        {
            return Err(Failure::TooLarge);
        }
        Ok(Download {
            response,
            remaining,
        })
    }
}

async fn execute(
    files: HttpFiles,
    operation: Operation,
    output: &mut impl Write,
) -> Result<(), Failure> {
    let result = match operation {
        Operation::Info { path } => json!({"kind":"entry","entry":files.info(&path).await?}),
        Operation::List {
            path,
            recursive,
            limit,
            cursor,
        } => json!({
            "kind":"listing","listing":files.list(&path, recursive, limit, cursor.as_deref()).await?,
        }),
        Operation::Download { path, max_bytes } => {
            let mut download = files.download(&path, max_bytes).await?;
            while let Some(bytes) = download.chunk().await? {
                for chunk in bytes.as_ref().chunks(CHUNK_BYTES) {
                    send(output, json!({"kind":"chunk", "size":chunk.len()}))
                        .map_err(|_| Failure::Upstream)?;
                    output
                        .write_all(chunk)
                        .and_then(|()| output.flush())
                        .map_err(|_| Failure::Upstream)?;
                }
            }
            json!({"kind":"finished"})
        }
    };
    send(output, result).map_err(|_| Failure::Upstream)
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request = serde_json::from_value(receive(input)?).map_err(|_| "invalid file request")?;
    match request {
        Request::Validate { definition } => {
            validate(&definition)?;
            send(output, json!({"kind":"validated"}))
        }
        Request::Execute {
            definition,
            base_url,
            token,
            operation,
        } => {
            let catalogue = Catalogue::parse(&definition)?;
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "could not initialize file runtime")?
                .block_on(async {
                    let connection = Connection::new(&base_url, token)?;
                    execute(
                        HttpFiles {
                            catalogue,
                            connection,
                        },
                        operation,
                        output,
                    )
                    .await
                });
            if let Err(failure) = result {
                send(output, json!({"kind":"error","code":failure.code()}))?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalogue(paths: &[&str]) -> Result<Catalogue, &'static str> {
        Catalogue::parse(&json!({"protocol":"http_files","files":paths}).to_string())
    }

    #[test]
    fn files_stay_below_the_configured_root_and_have_unique_locations() {
        for paths in [
            &["../note.txt"][..],
            &["/root.txt"],
            &["a/./b"],
            &["a//b"],
            &["a/"],
            &["a%2fb"],
            &["a\\b"],
            &["a", "a"],
            &["a", "a/b"],
        ] {
            assert!(catalogue(paths).is_err(), "{paths:?}");
        }
        let valid = catalogue(&["docs/b.txt", "notes/été.txt", "docs/a.txt"]).unwrap();
        let names = |path, recursive| {
            valid
                .entries(path, recursive)
                .map(|entry| entry.path)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("", false), ["docs", "notes"]);
        assert_eq!(
            names("", true),
            ["docs", "docs/a.txt", "docs/b.txt", "notes", "notes/été.txt"]
        );
        assert_eq!(names("docs", false), ["docs/a.txt", "docs/b.txt"]);
    }
}
