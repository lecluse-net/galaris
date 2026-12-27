//! CalDAV and iCloud collection discovery, synchronization and conditional writes.

#[path = "carddav.rs"]
pub(crate) mod carddav;

use std::collections::{BTreeMap, BTreeSet};

use reqwest::{
    Method, StatusCode,
    header::{self, HeaderMap, HeaderValue},
};
use roxmltree::{Document, Node};
use url::Url;

use super::monitor::{Event, report};
use super::transport::{self, Authorization, Request, Response};

const DAV: &str = "DAV:";
const CALENDAR: &str = "urn:ietf:params:xml:ns:caldav";
const MULTIGET: usize = 100;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Error {
    Transport(transport::Error),
    InvalidResponse,
    OutsideCollection,
    InvalidSyncToken,
    Conflict,
}

impl From<transport::Error> for Error {
    fn from(error: transport::Error) -> Self {
        Self::Transport(error)
    }
}

pub(crate) struct Collection {
    pub(crate) href: Url,
    pub(crate) label: String,
    pub(crate) writable: bool,
}

#[derive(PartialEq)]
pub(crate) struct Change {
    pub(crate) href: Url,
    pub(crate) etag: Option<String>,
    pub(crate) content: Option<Vec<u8>>,
    pub(crate) deleted: bool,
}

pub(crate) struct Changes {
    pub(crate) changes: Vec<Change>,
    pub(crate) token: Option<String>,
    pub(crate) full: bool,
}

pub(crate) struct Provider<'a> {
    pub(crate) auth: Authorization<'a>,
    pub(crate) icloud: bool,
}

impl Provider<'_> {
    pub(crate) async fn discover(&self, url: &Url) -> Result<Vec<Collection>, Error> {
        let body = r#"<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:resourcetype/><d:displayname/><d:current-user-principal/><c:calendar-home-set/><d:current-user-privilege-set/></d:prop></d:propfind>"#;
        let mut current = url.clone();
        let mut visited = BTreeSet::new();
        loop {
            if !visited.insert(current.clone()) {
                break;
            }
            let response = self.dav(b"PROPFIND", &current, body, &[]).await?;
            current = response.final_url;
            let content = xml_text(&response.content)?;
            let doc = multistatus(&content)?;
            let mut calendars = Vec::new();
            let mut next = None;
            for entry in responses(&doc) {
                let href = href(
                    &current,
                    text(entry, DAV, "href").ok_or(Error::InvalidResponse)?,
                    self.icloud,
                )?;
                if property(entry, DAV, "resourcetype")
                    .is_some_and(|node| child(node, CALENDAR, "calendar").is_some())
                {
                    let writable =
                        property(entry, DAV, "current-user-privilege-set").is_some_and(|node| {
                            node.descendants().any(|node| {
                                node.has_tag_name((DAV, "all")) || node.has_tag_name((DAV, "write"))
                            })
                        });
                    let label = property(entry, DAV, "displayname")
                        .and_then(|node| node.text())
                        .filter(|label| !label.is_empty())
                        .unwrap_or("Calendar");
                    calendars.push(Collection {
                        href: href.clone(),
                        label: label.to_owned(),
                        writable,
                    });
                }
                if collection_eq(&href, &current) {
                    next = property(entry, CALENDAR, "calendar-home-set")
                        .and_then(|node| text(node, DAV, "href"))
                        .or_else(|| {
                            property(entry, DAV, "current-user-principal")
                                .and_then(|node| text(node, DAV, "href"))
                        });
                }
            }
            if !calendars.is_empty() {
                report(Event::Discover(calendars.len())).await;
                return Ok(calendars);
            }
            let Some(next) = next else {
                break;
            };
            current = href(&current, next, self.icloud)?;
        }
        Err(Error::InvalidResponse)
    }

    pub(crate) async fn changes(&self, url: &Url, token: Option<&str>) -> Result<Changes, Error> {
        let mut current = token.map(str::to_owned);
        let mut merged = BTreeMap::new();
        let mut downloaded = 0;
        let mut requested = BTreeSet::new();
        loop {
            if !requested.insert(current.clone()) {
                return Err(Error::InvalidResponse);
            }
            let (mut page, truncated) = self.page(url, current.as_deref()).await?;
            // A complete fallback replaces, rather than supplements, partial pages.
            if page.full && current.is_some() {
                downloaded = 0;
                merged.clear();
            }
            let missing: Vec<_> = page
                .changes
                .iter()
                .filter(|change| !change.deleted && change.content.is_none())
                .map(|change| change.href.clone())
                .collect();
            let mut fetched = BTreeMap::new();
            let received = downloaded
                + page
                    .changes
                    .iter()
                    .filter(|item| !item.deleted && item.content.is_some())
                    .count();
            let total = (!truncated).then_some(received + missing.len());
            report(Event::Download(received, total)).await;
            for chunk in missing.chunks(MULTIGET) {
                fetched.extend(self.multiget(url, chunk).await?);
                report(Event::Download(received + fetched.len(), total)).await;
            }
            for mut change in page.changes.drain(..) {
                if !change.deleted && change.content.is_none() {
                    change = fetched.remove(&change.href).ok_or(Error::InvalidResponse)?;
                }
                let present = !change.deleted;
                let old = merged.insert(change.href.clone(), change);
                downloaded += usize::from(present);
                downloaded -= usize::from(old.is_some_and(|entry| !entry.deleted));
            }
            report(Event::Download(
                downloaded,
                (!truncated).then_some(downloaded),
            ))
            .await;
            if !truncated {
                return Ok(Changes {
                    changes: merged.into_values().collect(),
                    token: page.token,
                    full: token.is_none() || page.full,
                });
            }
            if page
                .token
                .as_deref()
                .is_none_or(|value| value.is_empty() || Some(value) == current.as_deref())
            {
                return Err(Error::InvalidResponse);
            }
            current = page.token;
        }
    }

    async fn page(&self, url: &Url, token: Option<&str>) -> Result<(Changes, bool), Error> {
        let body = format!(
            r#"<d:sync-collection xmlns:d="DAV:"><d:sync-token>{}</d:sync-token><d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>"#,
            escape_xml(token.unwrap_or_default())
        );
        let mut response = self
            .dav(
                b"REPORT",
                url,
                &body,
                &[
                    StatusCode::FORBIDDEN,
                    StatusCode::METHOD_NOT_ALLOWED,
                    StatusCode::NOT_IMPLEMENTED,
                ],
            )
            .await?;
        if response.status == StatusCode::FORBIDDEN {
            let content = xml_text(&response.content)?;
            let doc = xml(&content)?;
            if doc
                .descendants()
                .any(|node| node.has_tag_name((DAV, "valid-sync-token")))
            {
                return Err(Error::InvalidSyncToken);
            }
            return Err(transport::Error::Http(response.status).into());
        }
        let fallback = [StatusCode::METHOD_NOT_ALLOWED, StatusCode::NOT_IMPLEMENTED]
            .contains(&response.status);
        if fallback {
            let body = r#"<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"/></c:comp-filter></c:filter></c:calendar-query>"#;
            response = self.dav(b"REPORT", url, body, &[]).await?;
        }
        parse_changes(
            url,
            &response.content,
            fallback || token.is_none(),
            self.icloud,
        )
    }

    async fn multiget(&self, url: &Url, resources: &[Url]) -> Result<BTreeMap<Url, Change>, Error> {
        let mut body = r#"<c:calendar-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop>"#.to_owned();
        for resource in resources {
            body.push_str(&format!("<d:href>{}</d:href>", escape_xml(resource.path())));
        }
        body.push_str("</c:calendar-multiget>");
        let response = self.dav(b"REPORT", url, &body, &[]).await?;
        let (page, truncated) = parse_changes(url, &response.content, false, self.icloud)?;
        let mut result = BTreeMap::new();
        let expected = resources.iter().collect::<BTreeSet<_>>();
        for change in page.changes {
            if change.deleted
                || change.content.is_none()
                || !expected.contains(&change.href)
                || result.insert(change.href.clone(), change).is_some()
            {
                return Err(Error::InvalidResponse);
            }
        }
        if truncated || result.len() != expected.len() {
            return Err(Error::InvalidResponse);
        }
        Ok(result)
    }

    pub(crate) async fn fetch(&self, url: &Url) -> Result<Option<Response>, Error> {
        let response = self
            .send(
                Method::GET,
                url,
                HeaderMap::new(),
                None,
                &[StatusCode::NOT_FOUND],
                true,
            )
            .await?;
        Ok((response.status != StatusCode::NOT_FOUND).then_some(response))
    }

    pub(crate) async fn put(
        &self,
        url: &Url,
        content: &[u8],
        etag: Option<&str>,
    ) -> Result<Response, Error> {
        let mut headers = HeaderMap::new();
        if let Some(tag) = etag {
            headers.insert(header::IF_MATCH, strong_etag(tag)?);
        } else {
            headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        }
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/calendar; charset=utf-8"),
        );
        self.push(Method::PUT, url, headers, Some(content)).await
    }

    pub(crate) async fn remove(&self, url: &Url, etag: &str) -> Result<(), Error> {
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_MATCH, strong_etag(etag)?);
        self.push(Method::DELETE, url, headers, None)
            .await
            .map(|_| ())
    }

    async fn push(
        &self,
        method: Method,
        url: &Url,
        headers: HeaderMap,
        body: Option<&[u8]>,
    ) -> Result<Response, Error> {
        let statuses = [StatusCode::CONFLICT, StatusCode::PRECONDITION_FAILED];
        let response = self
            .send(method, url, headers, body, &statuses, false)
            .await?;
        if statuses.contains(&response.status) {
            Err(Error::Conflict)
        } else {
            Ok(response)
        }
    }

    async fn dav(
        &self,
        method: &[u8],
        url: &Url,
        body: &str,
        statuses: &[StatusCode],
    ) -> Result<Response, Error> {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/xml; charset=utf-8"),
        );
        headers.insert(
            reqwest::header::HeaderName::from_static("depth"),
            HeaderValue::from_static("1"),
        );
        let method = Method::from_bytes(method).map_err(|_| Error::InvalidResponse)?;
        self.send(method, url, headers, Some(body.as_bytes()), statuses, true)
            .await
    }

    async fn send(
        &self,
        method: Method,
        url: &Url,
        headers: HeaderMap,
        body: Option<&[u8]>,
        accept_status: &[StatusCode],
        allow_redirects: bool,
    ) -> Result<Response, Error> {
        Ok(transport::request(Request {
            method,
            url,
            auth: self.auth,
            headers,
            body,
            accept_status,
            allow_redirects,
            icloud: self.icloud,
        })
        .await?)
    }
}

fn strong_etag(value: &str) -> Result<HeaderValue, Error> {
    let bytes = value.as_bytes();
    if bytes.len() < 2
        || bytes.first() != Some(&b'"')
        || bytes.last() != Some(&b'"')
        || bytes[1..bytes.len() - 1].contains(&b'"')
    {
        return Err(Error::Conflict);
    }
    HeaderValue::from_str(value).map_err(|_| Error::Conflict)
}

// WebDAV supports both UTF-8 and UTF-16 (RFC 4918). Decode
// before parsing so the XML parser retains its DTD restrictions.
fn xml_text(bytes: &[u8]) -> Result<std::borrow::Cow<'_, str>, Error> {
    let (little, body) = match bytes {
        [0xff, 0xfe, rest @ ..] => (true, rest),
        [0xfe, 0xff, rest @ ..] => (false, rest),
        [b'<', 0, ..] => (true, bytes),
        [0, b'<', ..] => (false, bytes),
        _ => {
            return std::str::from_utf8(bytes)
                .map(std::borrow::Cow::Borrowed)
                .map_err(|_| Error::InvalidResponse);
        }
    };
    if !body.len().is_multiple_of(2) {
        return Err(Error::InvalidResponse);
    }
    let units = body.chunks_exact(2).map(|p| {
        if little {
            u16::from_le_bytes([p[0], p[1]])
        } else {
            u16::from_be_bytes([p[0], p[1]])
        }
    });
    char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .map(std::borrow::Cow::Owned)
        .map_err(|_| Error::InvalidResponse)
}

fn xml(content: &str) -> Result<Document<'_>, Error> {
    // roxmltree's default ParsingOptions reject DTDs.
    Document::parse(content).map_err(|_| Error::InvalidResponse)
}

fn multistatus(content: &str) -> Result<Document<'_>, Error> {
    let doc = xml(content)?;
    if !doc.root_element().has_tag_name((DAV, "multistatus")) {
        return Err(Error::InvalidResponse);
    }
    Ok(doc)
}

fn child<'a, 'i>(node: Node<'a, 'i>, ns: &str, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|node| node.has_tag_name((ns, name)))
}

fn text<'a, 'i>(node: Node<'a, 'i>, ns: &str, name: &str) -> Option<&'a str> {
    child(node, ns, name).and_then(|node| node.text())
}

fn status(node: Node<'_, '_>) -> Option<u16> {
    text(node, DAV, "status").and_then(|value| value.split_ascii_whitespace().nth(1)?.parse().ok())
}

fn property<'a, 'i>(entry: Node<'a, 'i>, ns: &str, name: &str) -> Option<Node<'a, 'i>> {
    entry
        .children()
        .filter(|node| node.has_tag_name((DAV, "propstat")) && status(*node) == Some(200))
        .find_map(|propstat| child(child(propstat, DAV, "prop")?, ns, name))
}

fn responses<'a, 'i>(doc: &'a Document<'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    doc.root_element()
        .children()
        .filter(|node| node.has_tag_name((DAV, "response")))
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn collection_eq(first: &Url, second: &Url) -> bool {
    first.as_str().trim_end_matches('/') == second.as_str().trim_end_matches('/')
}

fn href(base: &Url, value: &str, icloud: bool) -> Result<Url, Error> {
    let url = base.join(value).map_err(|_| Error::OutsideCollection)?;
    let url = transport::parse_https(url.as_str())?;
    if !transport::same_origin(base, &url, icloud) {
        return Err(Error::OutsideCollection);
    }
    Ok(url)
}

/// Check the component after every layer of percent decoding. The
/// provider still receives the original encoding, including literal '%'.
fn single_segment(value: &str) -> bool {
    let mut decoded = Vec::with_capacity(value.len());
    for byte in value.bytes() {
        decoded.push(byte);
        while let [.., b'%', a, b] = decoded.as_slice() {
            let (Some(a), Some(b)) = (char::from(*a).to_digit(16), char::from(*b).to_digit(16))
            else {
                break;
            };
            decoded.truncate(decoded.len() - 3);
            decoded.push((a * 16 + b) as u8);
        }
    }
    !matches!(decoded.as_slice(), b"" | b"." | b"..")
        && !decoded.iter().any(|b| matches!(b, b'/' | b'\\' | 0))
}

pub(crate) fn resource_href(base: &Url, value: &str, icloud: bool) -> Result<Url, Error> {
    let url = href(base, value, icloud)?;
    // The URL crate canonicalizes encoded dot segments. Reject encoded path
    // separators as well so downstream DAV servers cannot re-interpret nesting.
    let prefix = format!("{}/", base.path().trim_end_matches('/'));
    let tail = url
        .path()
        .strip_prefix(&prefix)
        .ok_or(Error::OutsideCollection)?;
    if !single_segment(tail) {
        return Err(Error::OutsideCollection);
    }
    Ok(url)
}

fn parse_changes(
    url: &Url,
    content: &[u8],
    full: bool,
    icloud: bool,
) -> Result<(Changes, bool), Error> {
    let content = xml_text(content)?;
    let doc = multistatus(&content)?;
    let mut changes = BTreeMap::new();
    let mut truncated = false;
    for entry in responses(&doc) {
        let value = text(entry, DAV, "href").ok_or(Error::InvalidResponse)?;
        let address = href(url, value, icloud)?;
        let code = status(entry);
        if child(entry, DAV, "status").is_some() && code.is_none() {
            return Err(Error::InvalidResponse);
        }
        if collection_eq(&address, url) {
            match code {
                Some(507) => truncated = true,
                None | Some(200) => {}
                _ => return Err(Error::InvalidResponse),
            }
            continue;
        }
        let address = resource_href(url, value, icloud)?;
        let deleted = code == Some(404);
        if !matches!(code, Some(404) | Some(200) | None) {
            return Err(Error::InvalidResponse);
        }
        let etag = property(entry, DAV, "getetag")
            .and_then(|node| node.text())
            .map(str::to_owned);
        let body = property(entry, CALENDAR, "calendar-data")
            .and_then(|node| node.text())
            .map(|value| value.as_bytes().to_vec());
        let change = Change {
            href: address.clone(),
            etag,
            content: body,
            deleted,
        };
        if let Some(prior) = changes.get(&address) {
            if prior != &change {
                return Err(Error::InvalidResponse);
            }
        } else {
            changes.insert(address, change);
        }
    }
    Ok((
        Changes {
            changes: changes.into_values().collect(),
            token: text(doc.root_element(), DAV, "sync-token").map(str::to_owned),
            full,
        },
        truncated,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_and_identical_duplicates_preserve_the_change_once() {
        let base = Url::parse("https://calendar.example.invalid/dav/main/").unwrap();
        let item = r#"<d:response><d:href>/dav/main/event.ics</d:href><d:propstat><d:prop><d:getetag>"v1"</d:getetag><c:calendar-data>Été</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#;
        let xml = format!(
            r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">{item}{item}</d:multistatus>"#
        );
        for little in [true, false] {
            let bytes: Vec<u8> = std::iter::once(0xfeff)
                .chain(xml.encode_utf16())
                .flat_map(|x| {
                    if little {
                        x.to_le_bytes()
                    } else {
                        x.to_be_bytes()
                    }
                })
                .collect();
            let (page, _) = parse_changes(&base, &bytes, true, false).unwrap();
            assert_eq!(page.changes.len(), 1);
            assert_eq!(page.changes[0].content.as_deref(), Some("Été".as_bytes()));
            assert!(parse_changes(&base, &bytes[1..], true, false).is_err());
        }
        let conflict = xml.replacen("v1", "v2", 1);
        assert!(parse_changes(&base, conflict.as_bytes(), true, false).is_err());
    }

    #[test]
    fn complete_and_truncated_snapshots_preserve_explicit_deletions_only() {
        let url = Url::parse("https://calendar.example.invalid/dav/main/").unwrap();
        let content = br#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
          <d:response><d:href>/dav/main/</d:href><d:status>HTTP/1.1 507 Insufficient Storage</d:status></d:response>
          <d:response><d:href>/dav/main/gone.ics</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>
          <d:response><d:href>/dav/main/new.ics</d:href><d:propstat><d:prop><d:getetag>"v1"</d:getetag><c:calendar-data>synthetic</c:calendar-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
          <d:sync-token>next</d:sync-token></d:multistatus>"#;
        let (changes, truncated) = parse_changes(&url, content, false, false).unwrap();
        assert!(truncated);
        assert_eq!(changes.token.as_deref(), Some("next"));
        assert!(changes.changes[0].deleted);
        assert_eq!(changes.changes[1].etag.as_deref(), Some("\"v1\""));
        assert_eq!(
            changes.changes[1].content.as_deref(),
            Some(b"synthetic".as_slice())
        );
        let invalid = String::from_utf8(content.to_vec())
            .unwrap()
            .replace("404 Not Found", "500 Server Error");
        assert!(matches!(
            parse_changes(&url, invalid.as_bytes(), true, false),
            Err(Error::InvalidResponse)
        ));
    }

    #[test]
    fn neighbors_encoded_separators_and_weak_etags_cannot_target_writes() {
        let url = Url::parse("https://calendar.example.invalid/dav/main/").unwrap();
        for value in [
            "../sibling.ics",
            "nested/event.ics",
            "nested%2fevent.ics",
            "nested%5cevent.ics",
            "nested%252fevent.ics",
            "%252e%252e",
            "nested%25%32%66event.ics",
            "https://different.example.invalid/dav/main/event.ics",
        ] {
            assert!(resource_href(&url, value, false).is_err(), "{value}");
        }
        assert!(resource_href(&url, "meeting%20test.ics", false).is_ok());
        assert!(resource_href(&url, "100%25.ics", false).is_ok());
        assert_eq!(strong_etag("W/\"weak\"").unwrap_err(), Error::Conflict);
        assert_eq!(
            strong_etag("\"first\",\"second\"").unwrap_err(),
            Error::Conflict
        );
        assert!(strong_etag("\"strong\"").is_ok());
    }
}
