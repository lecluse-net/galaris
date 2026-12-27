//! CardDAV collection access using the same pinned DAV transport as CalDAV.
use super::*;
use serde_json::{Value, json};

const CARD: &str = "urn:ietf:params:xml:ns:carddav";
const QUERY: &str = r#"<c:addressbook-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:prop><d:getetag/><c:address-data/></d:prop><c:filter/></c:addressbook-query>"#;

fn parse(base: &Url, content: &[u8]) -> Result<Vec<Value>, Error> {
    let content = xml_text(content)?;
    let doc = multistatus(&content)?;
    let mut rows = BTreeMap::new();
    for entry in responses(&doc) {
        let href = text(entry, DAV, "href").ok_or(Error::InvalidResponse)?;
        let url = resource_href(base, href, false)?;
        let key = url
            .path()
            .rsplit('/')
            .next()
            .ok_or(Error::InvalidResponse)?;
        let etag = property(entry, DAV, "getetag").and_then(|v| v.text());
        let vcard = property(entry, CARD, "address-data")
            .and_then(|v| v.text())
            .ok_or(Error::InvalidResponse)?;
        let card = json!({"locator":key,"etag":etag,"vcard":vcard});
        // Read-through list. An extra entry for the same key cannot
        // discard all the other cards.
        rows.insert(key.to_owned(), card);
    }
    Ok(rows.into_values().collect())
}

pub(crate) async fn list(provider: &Provider<'_>, base: &Url) -> Result<Vec<Value>, Error> {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    headers.insert("depth", HeaderValue::from_static("1"));
    let response = provider
        .send(
            Method::from_bytes(b"REPORT").map_err(|_| Error::InvalidResponse)?,
            base,
            headers,
            Some(QUERY.as_bytes()),
            &[],
            false,
        )
        .await?;
    parse(base, &response.content)
}

pub(crate) async fn read(provider: &Provider<'_>, url: &Url) -> Result<Value, Error> {
    let response = provider
        .send(Method::GET, url, HeaderMap::new(), None, &[], false)
        .await?;
    let vcard = std::str::from_utf8(&response.content).map_err(|_| Error::InvalidResponse)?;
    let etag = response
        .headers
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok());
    Ok(json!({"etag":etag,"vcard":vcard}))
}

pub(crate) async fn put(
    provider: &Provider<'_>,
    url: &Url,
    vcard: &str,
    etag: Option<&str>,
) -> Result<Value, Error> {
    let mut headers = HeaderMap::new();
    if let Some(etag) = etag {
        headers.insert(header::IF_MATCH, strong_etag(etag)?);
    } else {
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/vcard; charset=utf-8"),
    );
    let response = provider
        .push(Method::PUT, url, headers, Some(vcard.as_bytes()))
        .await?;
    Ok(json!({"etag":response.headers.get(header::ETAG).and_then(|v|v.to_str().ok())}))
}

#[test]
fn personal_workspace_carddav_collection_preserves_card_and_rejects_neighbour() {
    let base = Url::parse("https://contacts.example.invalid/book/").unwrap();
    let xml = r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/book/a.vcf</d:href><d:propstat><d:prop><d:getetag>"1"</d:getetag><c:address-data>BEGIN:VCARD
FN:Example
END:VCARD</c:address-data></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
    let full = "x".repeat(1_048_577);
    let large = xml.replace("FN:Example", &format!("FN:Example\nPHOTO:{full}"));
    let items = parse(&base, large.as_bytes()).unwrap();
    assert!(items[0]["vcard"].as_str().unwrap().contains(&full));
    assert_eq!(items[0]["locator"], "a.vcf");
    assert_eq!(items[0]["etag"], "\"1\"");
    assert!(parse(&base, xml.replace("/book/", "/other/").as_bytes()).is_err());
}
