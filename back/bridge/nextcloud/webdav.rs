//! Exact Nextcloud WebDAV descriptors for live catalogue admission.
use super::super::file_locator::decode;
use reqwest::{Client, Method, StatusCode, redirect::Policy};
use roxmltree::{Document, Node, ParsingOptions};
use sha2::{Digest, Sha256};
use std::time::Duration;
use url::Url;

mod mutation;
const BODY: &str = r#"<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getetag/><d:getlastmodified/><d:getcontenttype/></d:prop></d:propfind>"#;
const LIMIT: usize = 8 * 1024 * 1024;

pub(crate) struct WebDav {
    client: Client,
    root: Url,
    login: String,
    password: String,
}

fn child<'a, 'input>(node: Node<'a, 'input>, tag: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|n| n.has_tag_name(("DAV:", tag)))
}

struct Descriptor {
    directory: bool,
    etag: Option<String>,
}

fn validate(request: &Url, xml: &[u8]) -> Option<Descriptor> {
    let doc = Document::parse_with_options(
        std::str::from_utf8(xml).ok()?,
        ParsingOptions {
            nodes_limit: 100_000,
            allow_dtd: false,
            ..Default::default()
        },
    )
    .ok()?;
    let root = doc.root_element();
    if !root.has_tag_name(("DAV:", "multistatus")) {
        return None;
    }
    let mut rows = root
        .children()
        .filter(|n| n.has_tag_name(("DAV:", "response")));
    let row = rows.next()?;
    let href = child(row, "href")?.text()?;
    if rows.next().is_some() || href.starts_with("//") || href.contains(['?', '#', '\\']) {
        return None;
    }
    let path = if href.starts_with('/') {
        href.to_owned()
    } else {
        let absolute = Url::parse(href).ok()?;
        if absolute.origin() != request.origin()
            || !absolute.username().is_empty()
            || absolute.password().is_some()
        {
            return None;
        }
        absolute.path().to_owned()
    };
    if decode(&path)?.trim_end_matches('/') != decode(request.path())?.trim_end_matches('/') {
        return None;
    }
    let stat = row.children().find(|n| {
        n.has_tag_name(("DAV:", "propstat"))
            && child(*n, "status")
                .and_then(|s| s.text())
                .and_then(|s| s.split_ascii_whitespace().nth(1))
                == Some("200")
    })?;
    let prop = child(stat, "prop")?;
    let kind = child(prop, "resourcetype")?;
    if child(kind, "collection").is_none() {
        if let Some(size) = child(prop, "getcontentlength").and_then(|n| n.text()) {
            size.parse::<u64>().ok()?;
        }
    }
    Some(Descriptor {
        directory: child(kind, "collection").is_some(),
        etag: child(prop, "getetag")
            .and_then(|n| n.text())
            .map(str::to_owned),
    })
}

impl WebDav {
    pub(crate) fn new(base: &str, login: String, password: String) -> Option<Self> {
        let mut root = Url::parse(base).ok()?;
        if !matches!(root.scheme(), "https" | "http")
            || root.query().is_some()
            || root.fragment().is_some()
            || !root.username().is_empty()
            || root.password().is_some()
            || login.is_empty()
            || login.contains(['/', ':', '\\'])
            || matches!(login.as_str(), "." | "..")
            || login.chars().any(char::is_control)
            || password.is_empty()
        {
            return None;
        }
        root.path_segments_mut().ok()?.pop_if_empty().extend([
            "remote.php",
            "dav",
            "files",
            login.as_str(),
        ]);
        // A live catalogue lookup may be the first HTTP client in this process.
        // Use the server's Rustls provider without replacing an installed one.
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let client = Client::builder()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .build()
            .ok()?;
        Some(Self {
            client,
            root,
            login,
            password,
        })
    }

    async fn descriptor(&self, encoded: &str) -> Option<(Url, Descriptor)> {
        let (url, xml) = self.properties(encoded, "0").await.ok()?;
        let descriptor = validate(&url, &xml)?;
        Some((url, descriptor))
    }

    async fn properties(&self, encoded: &str, depth: &str) -> Result<(Url, Vec<u8>), StatusCode> {
        if encoded.len() > 4096 || encoded.contains(['?', '#']) {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        let path = decode(encoded).ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
        let mut url = self.root.clone();
        if !path.is_empty() {
            url.path_segments_mut()
                .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?
                .extend(path.split('/').filter(|p| !p.is_empty()));
        }
        let mut response = self
            .client
            .request(Method::from_bytes(b"PROPFIND").unwrap(), url.clone())
            .basic_auth(&self.login, Some(&self.password))
            .header("Depth", depth)
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(BODY)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    StatusCode::GATEWAY_TIMEOUT
                } else {
                    StatusCode::BAD_GATEWAY
                }
            })?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED
        ) {
            return Err(StatusCode::NOT_FOUND);
        }
        if response.status() != StatusCode::MULTI_STATUS
            || response.content_length().is_some_and(|n| n > LIMIT as u64)
        {
            return Err(StatusCode::BAD_GATEWAY);
        }
        let mut xml = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?
        {
            if chunk.len() > LIMIT - xml.len() {
                return Err(StatusCode::BAD_GATEWAY);
            }
            xml.extend_from_slice(&chunk);
        }
        Ok((url, xml))
    }

    pub(crate) async fn readable(&self, encoded: &str) -> Option<()> {
        self.descriptor(encoded).await.map(|_| ())
    }

    pub(crate) async fn open(&self, encoded: &str) -> Option<reqwest::Response> {
        self.open_range(encoded, None).await
    }

    pub(crate) async fn open_range(
        &self,
        encoded: &str,
        span: Option<(u64, u64)>,
    ) -> Option<reqwest::Response> {
        let (url, descriptor) = self.descriptor(encoded).await?;
        if descriptor.directory {
            return None;
        }
        let mut request = self
            .client
            .get(url)
            .basic_auth(&self.login, Some(&self.password))
            .header("Accept-Encoding", "identity");
        if let Some((first, length)) = span {
            let last = first.checked_add(length.checked_sub(1)?)?;
            request = request.header("Range", format!("bytes={first}-{last}"));
        }
        let response = request.send().await.ok()?;
        if (response.status() != StatusCode::OK
            && !(span.is_some() && response.status() == StatusCode::PARTIAL_CONTENT))
            || response.headers().get("etag").map(|v| v.as_bytes())
                != descriptor.etag.as_ref().map(|s| s.as_bytes())
        {
            return None;
        }
        Some(response)
    }

    pub(crate) async fn checksum(&self, encoded: &str) -> Option<String> {
        // Same ceiling as the historical versioned download. Stream directly
        // into the digest and discard all bytes on any change of revision.
        const MAX_BYTES: u64 = 512 * 1024 * 1024;
        let mut response = self.open(encoded).await?;
        if response.content_length().is_some_and(|n| n > MAX_BYTES) {
            return None;
        }
        let mut left = MAX_BYTES;
        let mut hash = Sha256::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            left = left.checked_sub(chunk.len() as u64)?;
            hash.update(chunk);
        }
        Some(format!("{:x}", hash.finalize()))
    }
}

pub(crate) struct Entry {
    pub path: String,
    pub directory: bool,
    pub size: u64,
    pub modified: Option<String>,
    pub mime: String,
    pub etag: Option<String>,
}

impl WebDav {
    pub(crate) async fn browse(&self, encoded: &str, list: bool) -> Result<Vec<Entry>, StatusCode> {
        let (url, xml) = self
            .properties(encoded, if list { "1" } else { "0" })
            .await?;
        entries(&self.root, &url, &xml, list).ok_or(StatusCode::BAD_GATEWAY)
    }
}

fn entries(root: &Url, url: &Url, xml: &[u8], list: bool) -> Option<Vec<Entry>> {
    let doc = Document::parse_with_options(
        std::str::from_utf8(xml).ok()?,
        ParsingOptions {
            nodes_limit: 100_000,
            allow_dtd: false,
            ..Default::default()
        },
    )
    .ok()?;
    let envelope = doc.root_element();
    if !envelope.has_tag_name(("DAV:", "multistatus")) {
        return None;
    }
    let prefix = decode(root.path())?;
    let requested = decode(url.path())?;
    let parent = requested.strip_prefix(&prefix)?.trim_matches('/');
    let mut found = false;
    let mut items = std::collections::BTreeMap::new();
    for row in envelope
        .children()
        .filter(|n| n.has_tag_name(("DAV:", "response")))
    {
        let href = child(row, "href")?.text()?;
        if href.starts_with("//") || href.contains(['?', '#', '\\']) {
            return None;
        }
        let decoded = if href.starts_with('/') {
            decode(href)?
        } else {
            let other = Url::parse(href).ok()?;
            if other.origin() != url.origin()
                || !other.username().is_empty()
                || other.password().is_some()
            {
                return None;
            }
            decode(other.path())?
        };
        let suffix = decoded.strip_prefix(&prefix)?;
        if !suffix.is_empty() && !suffix.starts_with('/') {
            return None;
        }
        let path = suffix.trim_matches('/');
        if path != parent && (!list || path.rsplit_once('/').map_or("", |v| v.0) != parent) {
            return None;
        }
        let stat = row.children().find(|node| {
            node.has_tag_name(("DAV:", "propstat"))
                && child(*node, "status")
                    .and_then(|n| n.text())
                    .and_then(|s| s.split_whitespace().nth(1))
                    == Some("200")
        })?;
        let prop = child(stat, "prop")?;
        let directory = child(child(prop, "resourcetype")?, "collection").is_some();
        if path == parent {
            if found || (list && !directory) {
                return None;
            }
            found = true;
            if list {
                continue;
            }
        }
        let field = |key| child(prop, key).and_then(|n| n.text()).map(str::to_owned);
        let entry = Entry {
            path: path.to_owned(),
            directory,
            size: if directory {
                0
            } else {
                field("getcontentlength")
                    .as_deref()
                    .unwrap_or("0")
                    .parse()
                    .ok()?
            },
            mime: field("getcontenttype").unwrap_or_else(|| {
                mime_guess::from_path(path)
                    .first_or_octet_stream()
                    .to_string()
            }),
            modified: field("getlastmodified"),
            etag: field("getetag"),
        };
        if items.insert(path.to_owned(), entry).is_some() {
            return None;
        }
    }
    found.then(|| items.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn listing_rejects_duplicate_outside_and_descendant_paths() {
        let base = Url::parse("https://synthetic.invalid/files/user").unwrap();
        let folder = base.join("/files/user/project").unwrap();
        let row = |path: &str| {
            format!(
                r#"<d:response><d:href>{path}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#
            )
        };
        let list = |path: &str| {
            let xml = format!(
                r#"<d:multistatus xmlns:d="DAV:">{}{}</d:multistatus>"#,
                row(folder.path()),
                row(path)
            );
            entries(&base, &folder, xml.as_bytes(), true)
        };
        assert_eq!(
            list("/files/user/project/f%20x").unwrap()[0].path,
            "project/f x"
        );
        for bad in [
            "/files/user/project",
            "/files/other/project/a",
            "/files/user/project/a/b",
            "/files/user/project/%2e%2e",
        ] {
            assert!(list(bad).is_none());
        }
    }
}
