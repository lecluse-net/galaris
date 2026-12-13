use crate::core::editorial::fragment::{Element, Profile, parse_fragment};
use crate::core::http::ApiError;
use axum::http::StatusCode;
use std::collections::BTreeSet;
use uuid::Uuid;

type Reference = (Uuid, Option<Uuid>);

fn parse(value: &str) -> Option<Reference> {
    let value = value.trim();
    if let Some((scheme, source)) = value.split_once("://") {
        if !scheme.eq_ignore_ascii_case("document") {
            return None;
        }
        if let Some((doc, attachment)) = source.split_once("/attachments/") {
            return Some((doc.parse().ok()?, Some(attachment.parse().ok()?)));
        }
        return Some((source.parse().ok()?, None));
    }
    let (path, query) = value.split('#').next()?.split_once('?')?;
    if !matches!(path, "/documents" | "/memory/documents") {
        return None;
    }
    let (mut doc, mut attachment) = (None, None);
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if value.is_empty() {
            continue;
        }
        match key.as_ref() {
            "document_id" if doc.is_none() => doc = Some(value.parse().ok()?),
            "attachment_id" if attachment.is_none() => attachment = Some(value.parse().ok()?),
            _ => {}
        }
    }
    Some((doc?, attachment))
}

fn visit(element: Element<'_>, result: &mut BTreeSet<Reference>) {
    let attrs = element.attributes();
    let value = match element.tag() {
        "a" => attrs
            .get("data-rich-reference")
            .filter(|s| !s.is_empty())
            .or_else(|| attrs.get("href")),
        "img" | "audio" | "video" | "source" => attrs.get("src"),
        _ => None,
    };
    if let Some(reference) = value.and_then(|v| parse(v)) {
        result.insert(reference);
    }
    for child in element.elements() {
        visit(child, result);
    }
}

pub(super) fn collect(content: &str) -> Result<BTreeSet<Reference>, ApiError> {
    // An unsupported legacy fragment must never look like an empty set of links.
    let fragment = parse_fragment(content, Profile::Document, false)
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid document content"))?;
    let mut result = BTreeSet::new();
    for element in fragment.elements() {
        visit(element, &mut result);
    }
    Ok(result)
}

#[test]
fn explicit_local_references_ignore_off_site_viewer_links() {
    let id = Uuid::new_v4();
    let a = Uuid::new_v4();
    assert_eq!(
        parse(&format!("document://{id}/attachments/{a}")),
        Some((id, Some(a)))
    );
    assert_eq!(
        parse(&format!("/documents?document_id={id}&attachment_id={a}")),
        Some((id, Some(a)))
    );
    assert!(
        parse(&format!(
            "https://example.invalid/documents?document_id={id}"
        ))
        .is_none()
    );
    assert!(parse(&format!("document://{id}?ignore=1")).is_none());
    assert_eq!(
        collect(&format!("<p><a href=\"document://{id}\">source</a></p>")).unwrap(),
        BTreeSet::from([(id, None)])
    );
}
