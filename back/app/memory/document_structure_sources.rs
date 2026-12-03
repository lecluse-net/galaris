//! Read and parse only the current Document owner's structural source.

use std::{cell::RefCell, collections::BTreeSet};

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_storage::legacy_read::{native_resource_id, read_managed_text, read_native_text};
use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts, states::RawKind};
use sha2::{Digest, Sha256};

type Reference = (String, Option<String>);

fn reference(value: &str) -> Option<Reference> {
    // Historical urlsplit removes ASCII line folds and initial C0/space.
    let value = value.trim_start_matches(|character| character <= ' ').replace(['\r', '\n', '\t'], "");
    let (path, fragment) = value.split_once('#').unwrap_or((&value, ""));
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    if let Some((scheme, locator)) = path.split_once("://") {
        if !scheme.eq_ignore_ascii_case("document") || !query.is_empty() || !fragment.is_empty() {
            return None;
        }
        return match locator.split_once('/') {
            None => Some((native_resource_id(locator).ok()?, None)),
            Some((document, tail)) => Some((native_resource_id(document).ok()?,
                Some(native_resource_id(tail.strip_prefix("attachments/")?).ok()?))),
        };
    }
    if !matches!(path, "/documents" | "/memory/documents") { return None; }
    let (mut document, mut attachment) = (None, None);
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if value.is_empty() { continue; }
        if name == "document_id" && document.is_none() { document = Some(value); }
        else if name == "attachment_id" && attachment.is_none() { attachment = Some(value); }
    }
    Some((native_resource_id(document.as_deref()?).ok()?, match attachment {
        Some(value) => Some(native_resource_id(&value).ok()?),
        None => None,
    }))
}

#[derive(Default)]
struct References(RefCell<BTreeSet<Reference>>);

impl TokenSink for References {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let Token::TagToken(tag) = token else { return TokenSinkResult::Continue };
        if tag.kind != TagKind::StartTag { return TokenSinkResult::Continue; }
        let attr = |name: &str| tag.attrs.iter().rev().find(|attr| attr.name.local.as_ref() == name)
            .map(|attr| attr.value.as_ref()).filter(|value| !value.is_empty());
        let value = match tag.name.as_ref() {
            "a" => attr("data-rich-reference").or_else(|| attr("href")),
            "img" | "audio" | "video" | "source" => attr("src"),
            "script" if !tag.self_closing => return TokenSinkResult::RawData(RawKind::ScriptData),
            "style" if !tag.self_closing => return TokenSinkResult::RawData(RawKind::Rawtext),
            _ => None,
        };
        if let Some(reference) = value.and_then(reference) { self.0.borrow_mut().insert(reference); }
        TokenSinkResult::Continue
    }
}

fn references(html: &str) -> BTreeSet<Reference> {
    let tokenizer = Tokenizer::new(References::default(), TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(html.into());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink.0.into_inner()
}

pub(super) async fn document_references(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, id: &str,
) -> Result<BTreeSet<Reference>, String> {
    let row = query(
        "SELECT content, resource_id, provider_code, storage_kind, file_id::text, content_hash
         FROM public.documents WHERE id=$1::text::uuid AND deleted_at IS NULL AND document_format IN ('text','html')",
    ).bind(id).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read the locked Document structure source", &error))?;
    let Some(row) = row else { return Ok(BTreeSet::new()) };
    if let Some(content) = row.get::<Option<&str>, _>("content") {
        return Ok(references(content));
    }
    if row.get::<&str, _>("provider_code") != "native" {
        return Err("The Document structure source requires a non-native content provider".into());
    }
    let pointer: &str = row.get("resource_id");
    let native_id = native_resource_id(pointer)?;
    let expected: &str = row.get("content_hash");
    let historical: Option<String> = query_scalar(
        "SELECT content FROM public.document_revisions WHERE document_id=$1::text::uuid
            AND provider_code='native' AND resource_id=$2 AND content_hash=$3 AND content IS NOT NULL
         ORDER BY revision DESC LIMIT 1",
    ).bind(id).bind(pointer).bind(expected).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read the Document's own retained structure source", &error))?;
    let content = match historical {
        Some(content) => content,
        None => match (row.get::<&str, _>("storage_kind"), row.get::<Option<&str>, _>("file_id")) {
            ("file", Some(file)) if file == native_id => read_managed_text(file)?,
            ("text", None) => read_native_text(&native_id)?,
            _ => return Err("The Document structure source has an inconsistent storage address".into()),
        },
    };
    if format!("{:x}", Sha256::digest(content.as_bytes())) != expected {
        return Err("The retained Document structure source does not match its stored hash".into());
    }
    Ok(references(&content))
}
