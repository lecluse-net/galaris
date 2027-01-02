use super::super::{mindmap_summary, text_edit};
use super::*;
use crate::core::editorial::fragment::escape_text;
use scraper::{ElementRef, Html};
use std::io::{Cursor, Read};

fn plain(text: &str) -> String {
    let mut html = String::new();
    for line in text.split('\n') {
        html.push_str("<p>");
        html.push_str(&escape_text(line));
        html.push_str("</p>");
    }
    html
}

pub(crate) fn markdown(text: &str) -> String {
    use pulldown_cmark::{Event, Options, Parser, html};
    let events = Parser::new_ext(text, Options::ENABLE_TABLES).map(|event| match event {
        Event::Html(value) | Event::InlineHtml(value) => Event::Text(value),
        other => other,
    });
    let mut result = String::new();
    html::push_html(&mut result, events);
    result
}

// Filter the parsed DOM before the editorial codec. Native documents can
// contain applications, but an uploaded page must not activate scripts.
fn fragment(element: ElementRef<'_>, out: &mut String) {
    enum Event<'a> {
        Open(ElementRef<'a>),
        Close(&'a str),
        Text(&'a str, bool),
    }
    let mut pending = vec![Event::Open(element)];
    while let Some(event) = pending.pop() {
    let element = match event {
        Event::Open(element) => element,
        Event::Close(tag) => {
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
            continue;
        }
        Event::Text(text, style) => {
            if style { out.push_str(text); } else { out.push_str(&escape_text(text)); }
            continue;
        }
    };
    let tag = element.value().name();
    if matches!(
        tag,
        "script"
            | "iframe"
            | "object"
            | "embed"
            | "meta"
            | "base"
            | "link"
            | "title"
            | "noscript"
            | "template"
    ) {
        continue;
    }
    let html = matches!(tag, "html" | "body");
    let wrapped = tag != "head" && (!html || element.value().attrs().next().is_some());
    let tag = if html { "div" } else { tag };
    if wrapped {
        out.push('<');
        out.push_str(tag);
        for (attr, value) in element.value().attrs() {
            let lower = attr.to_ascii_lowercase();
            if lower.starts_with("on")
                || lower == "data-html-page"
                || (matches!(
                    lower.as_str(),
                    "src" | "href" | "action" | "formaction" | "xlink:href"
                ) && value.trim().to_ascii_lowercase().starts_with("javascript:"))
            {
                continue;
            }
            if !attr
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
            {
                continue;
            }
            out.push(' ');
            out.push_str(attr);
            out.push_str("=\"");
            out.push_str(&escape_text(value));
            out.push('"');
        }
        out.push('>');
    }
    if wrapped
        && !matches!(
            tag,
            "br" | "hr" | "img" | "input" | "source" | "wbr" | "col" | "area" | "track" | "param"
        )
    {
        pending.push(Event::Close(tag));
    }
    for child in element.children().rev() {
        if let Some(text) = child.value().as_text() {
            pending.push(Event::Text(text, tag == "style"));
        } else if let Some(child) = ElementRef::wrap(child) {
            pending.push(Event::Open(child));
        }
    }
    }
}

pub(super) fn zip_part(file: &[u8], name: &str, limit: usize) -> Result<Vec<u8>, ApiError> {
    let bad = || invalid("Invalid compressed Document source.");
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).map_err(|_| bad())?;
    if zip.has_duplicate_names() {
        return Err(bad());
    }
    let source = zip.by_name(name).map_err(|_| bad())?;
    let size = source.size();
    if size > limit as u64 || source.encrypted() || source.is_symlink() {
        return Err(bad());
    }
    let mut bytes = Vec::new();
    source
        .take(size.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| bad())?;
    if bytes.len() as u64 != size {
        return Err(bad());
    }
    Ok(bytes)
}

// Extract text from the first sheet or up to the first explicit page break.
// The isolated renderer receives escaped paragraphs, never the source archive.
pub(in crate::app::document) fn office_preview(file: &[u8], extension: &str) -> Option<String> {
    let (part, container) = match extension {
        "docx" => ("word/document.xml", "body"),
        "ods" => ("content.xml", "table"),
        _ => return None,
    };
    let xml = zip_part(file, part, crate::core::allocation_capacity()).ok()?;
    let doc = roxmltree::Document::parse(std::str::from_utf8(&xml).ok()?).ok()?;
    let body = doc.descendants().find(|node| node.tag_name().name() == container)?;
    let mut text = String::new();
    for node in body.descendants() {
        let tag = node.tag_name().name();
        if tag == "lastRenderedPageBreak"
            || tag == "br" && node.attributes().any(|a| a.name() == "type" && a.value() == "page")
        {
            break;
        }
        if matches!(tag, "p" | "br") {
            text.push('\n');
        } else if node.is_text() && node.ancestors().any(|p| {
            p.tag_name().name() == if extension == "docx" { "t" } else { "p" }
        }) {
            text.push_str(node.text()?);
        }
    }
    let text = text.trim();
    (!text.is_empty()).then(|| plain(text))
}

fn office(file: &[u8], part: &str, limit: usize) -> Result<String, ApiError> {
    let source = zip_part(file, part, limit)?;
    let doc = roxmltree::Document::parse(
        std::str::from_utf8(&source).map_err(|_| invalid("Invalid office document encoding."))?,
    )
    .map_err(|_| invalid("Invalid office document."))?;
    let mut result = String::new();
    for node in doc.descendants() {
        if node.is_text() {
            if node.parent_element().is_some_and(|p| {
                p.has_tag_name("t")
                    || part == "content.xml"
                        && p.ancestors()
                            .any(|a| a.has_tag_name("p") || a.has_tag_name("h"))
            }) {
                result.push_str(node.text().unwrap_or_default());
            }
        } else if node.has_tag_name("p") || node.has_tag_name("h") || node.has_tag_name("br") {
            result.push('\n');
        } else if node.has_tag_name("tab") {
            result.push('\t');
        }
    }
    Ok(plain(result.trim()))
}

fn convert(file: Upload, limit: usize) -> Result<(Format, String, Option<Upload>), ApiError> {
    let extension = std::path::Path::new(&file.name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if file.bytes.starts_with(b"%PDF-") {
        return Ok((Format::Text, String::new(), Some(file)));
    }
    let mime = match extension.as_str() {
        "md" | "markdown" => "text/markdown",
        "txt" => "text/plain",
        "json" => "application/json",
        "htm" | "html" => "text/html",
        "mindmap" => "application/vnd.galaris.mindmap+json",
        "mm" => "application/x-freemind",
        "opml" => "application/x-opml+xml",
        "xmind" => "application/vnd.xmind.workbook",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "odt" | "ods" | "odp" | "odg" => "application/vnd.oasis.opendocument.text",
        _ => file.mime.as_str(),
    };
    let decode = || {
        std::str::from_utf8(
            file.bytes
                .strip_prefix(b"\xef\xbb\xbf")
                .unwrap_or(&file.bytes),
        )
        .ok()
        .filter(|s| !s.contains('\0'))
        .ok_or_else(|| invalid("File requires UTF-8 text."))
    };
    match mime {
        "application/x-freemind" | "application/x-freeplane" => Ok((
            Format::Mindmap,
            super::maps::import(&file, "mm", limit)?,
            None,
        )),
        "application/x-opml+xml" | "text/x-opml" => Ok((
            Format::Mindmap,
            super::maps::import(&file, "opml", limit)?,
            None,
        )),
        "application/vnd.xmind.workbook" => Ok((
            Format::Mindmap,
            super::maps::import(&file, "xmind", limit)?,
            None,
        )),
        "application/json" => Ok((Format::Data, decode()?.to_owned(), None)),
        "application/vnd.galaris.mindmap+json" => Ok((Format::Mindmap, decode()?.to_owned(), None)),
        "text/plain" => Ok((Format::Text, plain(decode()?), None)),
        "text/markdown" | "text/x-markdown" => Ok((Format::Text, markdown(decode()?), None)),
        "text/html" => {
            let mut output = String::new();
            fragment(
                Html::parse_document(decode()?).root_element(),
                &mut output,
            );
            Ok((Format::Text, output, None))
        }
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Ok((
            Format::Text,
            office(&file.bytes, "word/document.xml", limit)?,
            Some(file),
        )),
        mime if mime.starts_with("application/vnd.oasis.opendocument.") => Ok((
            Format::Text,
            office(&file.bytes, "content.xml", limit)?,
            Some(file),
        )),
        _ => Ok((Format::Text, String::new(), Some(file))),
    }
}

pub(super) async fn prepare(
    state: &AppState,
    file: Upload,
    limit: usize,
) -> Result<(Format, Prepared), ApiError> {
    let size = file.bytes.len();
    let (format, mut source, original) = tokio::task::spawn_blocking(move || convert(file, limit))
        .await
        .map_err(|_| ApiError::internal())??;
    #[cfg(target_os = "linux")]
    if let Some(file) = &original {
        let pdf = file.mime == "application/pdf"
            || file.name.to_ascii_lowercase().ends_with(".pdf")
            || file.bytes.starts_with(b"%PDF-");
        if pdf {
            let pages = crate::app::document::pdf_reader::extract_text(file.bytes.clone(), &state.shutdown)
                .await
                .map_err(|_| invalid("Invalid or unsupported PDF."))?;
            source = plain(&pages.join("\n"));
        } else if source.is_empty()
            && let Ok(Some(bytes)) =
                crate::app::file_share::pdf::office_pdf(&file.bytes, &file.name, &file.mime).await
            && let Ok(pages) = crate::app::document::pdf_reader::extract_text(bytes, &state.shutdown).await
        {
            // Conversion is optional. The original remains downloadable even
            // when the local Office renderer cannot open this format.
            let converted = plain(&pages.join("\n"));
            if converted.len() <= limit {
                source = converted;
            }
        }
    }
    if source.len() > limit {
        return Err(too_large(limit));
    }
    let mut db = state.pool.acquire().await?;
    let (source, search) = match format {
        Format::Text if source.is_empty() => (source, String::new()),
        Format::Text => text_edit::prepare_creation(&mut db, source).await?,
        Format::Data => {
            let normalized = data_lifecycle::validate_source(&mut db, &source).await?;
            (source, normalized)
        }
        Format::Mindmap => {
            let search = mindmap_summary::extract(&source).map_err(invalid)?;
            (source, search)
        }
    };
    Ok((
        format,
        Prepared {
            source,
            search,
            attachments: original
                .into_iter()
                .map(|file| (Uuid::new_v4(), file))
                .collect(),
            size,
        },
    ))
}
