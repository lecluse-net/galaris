use super::*;
use scraper::{Html, Selector};
use std::collections::BTreeMap;

pub(super) struct Preview {
    title: String,
    description: String,
    site: String,
    pub(super) page: Option<Url>,
    pub(super) image: Option<Url>,
}

impl Preview {
    pub(super) fn fragment(&self, raw: &str) -> Result<String, ApiError> {
        let url = escape_text(raw);
        let title = escape_text(&self.title);
        let site = escape_text(&self.site);
        let description = if self.description.is_empty() {
            String::new()
        } else {
            format!("<p>{}</p>", escape_text(&self.description))
        };
        let html = format!(
            r#"<blockquote class="galaris-link-card galaris-web-card"><p><a href="{url}"><strong>{title}</strong></a></p>{description}<p><a href="{url}">{site}</a></p></blockquote>"#
        );
        normalize_fragment(&html, Profile::Document, true).map_err(|_| invalid())
    }
}

fn compact(text: &str, max: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

fn youtube(url: &Url) -> Option<String> {
    let host = url.domain()?;
    let parts: Vec<_> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    let id = match (host.strip_prefix("www.").unwrap_or(host), parts.as_slice()) {
        ("youtu.be", [id]) => id.to_string(),
        ("youtube.com" | "m.youtube.com" | "music.youtube.com", ["watch"])
            if url.path() == "/watch" =>
        {
            url.query_pairs().find(|(k, _)| k == "v")?.1.into_owned()
        }
        (
            "youtube.com" | "m.youtube.com" | "music.youtube.com",
            ["shorts" | "embed" | "live", id],
        ) => id.to_string(),
        _ => return None,
    };
    (id.len() == 11
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')))
    .then_some(id)
}

fn image_url(page: &Url, value: &str) -> Option<Url> {
    if value.trim().is_empty() {
        return None;
    }
    link_url(page.join(value.trim()).ok()?.as_str()).ok()
}

async fn video(transport: Transport, id: String) -> Preview {
    let mut endpoint = Url::parse("https://www.youtube.com/oembed").expect("fixed oEmbed host");
    endpoint
        .query_pairs_mut()
        .append_pair("url", &format!("https://www.youtube.com/watch?v={id}"))
        .append_pair("format", "json");
    let payload = (transport.0)(endpoint, 128 * 1024, false)
        .await
        .ok()
        .and_then(|(url, _, bytes)| {
            let body: Value = serde_json::from_slice(&bytes).ok()?;
            Some((url, body))
        });
    let field = |key: &str, max| {
        payload
            .as_ref()
            .and_then(|(_, body)| body[key].as_str())
            .map(|s| compact(s, max))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "YouTube".to_owned())
    };
    Preview {
        title: field("title", 300),
        description: String::new(),
        site: field("author_name", 160),
        page: None,
        image: payload
            .as_ref()
            .and_then(|(url, b)| image_url(url, b["thumbnail_url"].as_str()?))
            .or_else(|| Url::parse(&format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")).ok()),
    }
}

pub(super) fn page(url: Url, media: &str, bytes: &[u8]) -> Preview {
    let host = url.host_str().unwrap_or("Web");
    if !matches!(media, "text/html" | "application/xhtml+xml") {
        let name = url
            .path()
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(host);
        return Preview {
            title: compact(name, 300),
            description: String::new(),
            site: host.to_owned(),
            page: None,
            image: None,
        };
    }
    let html = Html::parse_document(&String::from_utf8_lossy(bytes));
    let mut meta = BTreeMap::new();
    let mut title = String::new();
    for node in html.select(&Selector::parse("title,meta").expect("fixed selector")) {
        if node.value().name() == "title" {
            if title.is_empty() {
                title = node.text().collect::<Vec<_>>().join(" ");
            }
        } else if let (Some(key), Some(content)) = (
            node.attr("property").or_else(|| node.attr("name")),
            node.attr("content"),
        ) && !content.trim().is_empty()
        {
            meta.entry(key.trim().to_ascii_lowercase())
                .or_insert(content.trim());
        }
    }
    let pick = |keys: &[&str]| keys.iter().find_map(|k| meta.get(*k).copied());
    let title = pick(&["og:title", "twitter:title"]).unwrap_or(&title);
    let description =
        pick(&["og:description", "twitter:description", "description"]).unwrap_or_default();
    let site = pick(&["og:site_name"]).unwrap_or(host);
    let image = [
        "og:image:secure_url",
        "og:image",
        "og:image:url",
        "twitter:image",
        "twitter:image:src",
    ]
    .into_iter()
    .find_map(|key| image_url(&url, meta.get(key)?));
    Preview {
        title: compact(if title.trim().is_empty() { host } else { title }, 300),
        description: compact(description, 600),
        site: compact(site, 160),
        image,
        page: Some(url),
    }
}

pub(super) async fn load(transport: Transport, url: Url) -> Result<Preview, ApiError> {
    if let Some(id) = youtube(&url) {
        return Ok(video(transport, id).await);
    }
    match (transport.0)(url.clone(), 1024 * 1024, true).await {
        Ok((url, media, bytes)) => Ok(page(url, &media, &bytes)),
        Err(error) if error.status().is_server_error() => {
            let host = url.host_str().unwrap_or("Web").to_owned();
            Ok(Preview {
                title: host.clone(),
                description: String::new(),
                site: host,
                image: None,
                page: None,
            })
        }
        Err(error) => Err(error),
    }
}
