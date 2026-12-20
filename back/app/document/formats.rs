//! The HTTP and MCP catalogues share the same immutable native descriptors.

use std::{collections::BTreeSet, sync::LazyLock};

use axum::{Json, Router, extract::State, http::HeaderMap, routing::get};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/formats", get(formats))
        .route("/api/documents/import-formats", get(import_formats))
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Format {
    #[default]
    Text,
    Data,
    Mindmap,
}

impl Format {
    pub(super) fn initial(self) -> (&'static str, &'static str, &'static str, Option<i32>) {
        match self {
            Self::Text => ("text", "text/html", "", Some(1)),
            Self::Data => ("data", "application/json", "[]", None),
            Self::Mindmap => (
                "mindmap",
                "application/vnd.galaris.mindmap+json",
                r#"{"version":1,"nodes":[{"id":"root","parent":null,"title":""}]}"#,
                None,
            ),
        }
    }
}

impl Format {
    const ALL: [Self; 3] = [Self::Text, Self::Data, Self::Mindmap];

    fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Text => &[".html", ".htm", ".md", ".markdown", ".txt"],
            Self::Data => &[".json"],
            Self::Mindmap => &[".mindmap", ".mm", ".opml", ".xmind"],
        }
    }

    fn descriptor(self) -> Value {
        let (code, media, _, _) = self.initial();
        let icon = match self {
            Self::Text => "description",
            Self::Data => "data_object",
            Self::Mindmap => "account_tree",
        };
        let rich = if matches!(self, Self::Data) { "fallback" } else { "native" };
        let thumbnail = if matches!(self, Self::Text) { "native" } else { "fallback" };
        json!({
            "code": code, "media_type": media, "storage_kind": "text", "icon": icon,
            "version": 1, "contract_version": 1, "provider": "galaris",
            "capabilities": {
                "editor": "native", "preview": "native", "embed": rich, "pdf": rich,
                "thumbnail": thumbnail, "native_export": "native", "import": "native"
            },
            "capability_complete": true, "qualification": "not_run",
            "import_extensions": self.extensions()
        })
    }
}

async fn formats(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    authorize::require_any(
        &state.pool, &actor, &headers, &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
    ).await?;
    let mut formats = catalogue().to_vec();
    let mut db = state.pool.acquire().await?;
    let plugins = crate::app::plugin::document_formats(&mut db).await.unwrap_or_else(|error| {
        tracing::warn!(?error, "Document plugins unavailable");
        Vec::new()
    });
    for plugin in plugins {
        let mut item = json!({
            "code":plugin.code, "provider":plugin.code, "version":plugin.version,
            "contract_version":1,"storage_kind":"file","media_type":"image/png","icon":"brush",
            "capabilities":{"editor":"native","preview":"native","embed":"fallback","pdf":"fallback",
                "thumbnail":"fallback","native_export":"native","import":"unavailable"},
            "capability_complete":false,"qualification":"not_run","import_extensions":[".png"]
        });
        if let Some(editor) = plugin.editor { item["plugin_editor"] = editor; }
        formats.push(item);
    }
    Ok(Json(formats))
}

pub(super) fn catalogue() -> &'static [Value] {
    static FORMATS: LazyLock<[Value; Format::ALL.len()]> =
        LazyLock::new(|| Format::ALL.map(Format::descriptor));
    FORMATS.as_slice()
}

async fn import_formats(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<&'static Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["DOCUMENT_EDIT"]).await?;
    static IMPORTS: LazyLock<Value> = LazyLock::new(import_catalogue);
    Ok(Json(&*IMPORTS))
}

fn import_catalogue() -> Value {
    let mut extensions = BTreeSet::from([
        ".doc", ".docx", ".odt", ".rtf", ".odg", ".odp", ".ppt", ".pptx", ".xls", ".xlsx",
        ".ods", ".pdf", ".epub", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".tif", ".tiff",
    ]);
    // Stable MIME aliases used by desktop file choosers, independent of the
    // container's system MIME database.
    let mut media_types = BTreeSet::from([
        "application/epub+zip",
        "application/msword",
        "application/pdf",
        "application/rtf",
        "application/vnd.ms-excel",
        "application/vnd.ms-powerpoint",
        "application/vnd.oasis.opendocument.graphics",
        "application/vnd.oasis.opendocument.presentation",
        "application/vnd.oasis.opendocument.spreadsheet",
        "application/vnd.oasis.opendocument.text",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "application/vnd.xmind.workbook",
        "application/x-freemind",
        "application/x-freeplane",
        "application/x-opml+xml",
        "image/gif",
        "image/jpeg",
        "image/png",
        "image/tiff",
        "image/webp",
        "text/markdown",
        "text/plain",
        "text/x-markdown",
        "text/x-opml",
    ]);
    for format in Format::ALL {
        if !format.extensions().is_empty() {
            extensions.extend(format.extensions().iter().copied());
            media_types.insert(format.initial().1);
        }
    }
    json!({"extensions": extensions, "media_types": media_types})
}
