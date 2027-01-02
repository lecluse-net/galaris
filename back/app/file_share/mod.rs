use crate::modules::Module;
pub(crate) mod locator;
pub(crate) mod portrait;

pub(crate) mod round_requests;
mod access;
pub(crate) mod agent_directory;
pub(crate) mod archive_read;
mod catalogue_binding;
mod catalogue_resources;
pub(crate) mod directory_search;
pub(crate) mod directory_receipts;
pub(crate) mod goal_directory;
pub(crate) mod process_directory;
pub(crate) mod process_requests;
mod process_attachments;
pub(crate) mod resource_directory;
pub(crate) mod skill_directory;
#[cfg(target_os = "linux")]
pub(crate) use catalogue_resources::{
    CatalogueMedia, catalogue_thumbnail, publish_thumbnail, render_thumbnail, thumbnail_cache,
};
#[cfg(target_os = "linux")]
pub(crate) use downloads::thumbnail::resource_thumbnail;
#[cfg(target_os = "linux")]
pub(crate) use downloads::{
    managed_metadata, open as open_managed_file, open_export, present as present_managed_file,
    verified_manifests,
};
pub(crate) mod tools;
pub(crate) mod creation;
mod discovery;
pub(crate) use discovery::bridge_protocols;
mod media_release;
mod observations;
pub(crate) use observations::{observe_received_resource, observe_received_resources};
mod chat_image;
pub(crate) use chat_image::attachment_ids;
#[cfg(target_os = "linux")]
pub(crate) use chat_image::readable_html_file;
pub(crate) use chat_image::{
    Image as ChatImage, describe_chat_image, resolve_chat_files, resolve_chat_image,
};
mod catalogue_probe;
pub(crate) use catalogue_binding::{catalogue_entries_sql, journal_entries_sql};
pub(crate) use catalogue_probe::{
    CatalogueEntry, CatalogueLocation, CatalogueProbeError, catalogue_archives, catalogue_locations, probe_catalogue,
};
pub(crate) mod browser;
mod console_browser;
pub(crate) use crate::app::console::uri::path as console_path;
#[cfg(target_os = "linux")]
pub(crate) use console_browser::dataset_attachment;
#[cfg(target_os = "linux")]
pub(crate) use console_browser::{agent_resource, process_descriptor, process_source, youtube_thumbnail};
pub(crate) use console_browser::{can_attach_in_chat, import_resource, internal_attachment, internal_descriptors};
/// An audit reference grants no access. Resolve it as a human browser read
/// and check the provider's current capabilities without returning metadata.
pub(crate) async fn can_inspect_source(
    state: &crate::core::http::AppState,
    actor: &crate::core::user::Actor,
    agent: i32,
    uri: &str,
) -> bool {
    console_browser::reads::describe(state, actor, agent, uri, true)
        .await
        .is_ok_and(|item| {
            item["capabilities"]
                .as_array()
                .is_some_and(|caps| caps.iter().any(|c| c == "read"))
        })
}
pub(crate) use browser::test_saved_connection;
pub(crate) mod console_proof;
pub(crate) mod documentation_navigation;
pub(crate) mod documentation_read;
mod input_sources;
pub(crate) use input_sources::{chat_attachments, input_sources, process_reply_names};
mod documentation_uri;
mod indexing;
pub(crate) use indexing::{FileTraversal, serve_index_maintenance};
pub(crate) mod index_graph;
pub(crate) mod index_search;
#[cfg(target_os = "linux")]
mod media;
mod media_admission;
mod media_console;
#[cfg(test)]
#[path = "tests/support/test_support.rs"]
pub(crate) mod test_support;
pub(crate) use media_admission::{documentation_sources_match, media_analysis_admission_sql};
mod connected;
mod plugin_files;
mod personal;
pub(crate) use personal::resource as personal_uri;
pub(crate) use connected::{probe_remote_media, prove_connected_in};
pub(crate) use media_console::{MediaCheck, MediaObservation};

/// Determine whether the exact attached Service named by `live.service_id`
/// could resolve through a File Share or Messenger provider. Configuration is
/// only a prerequisite for an external proof, never a successful proof.
pub(crate) fn configured_document_provider_sql() -> &'static str {
    include_str!("configured_document_provider.sql")
}
#[cfg(target_os = "linux")]
pub(crate) mod analysis;
#[cfg(target_os = "linux")]
mod downloads;
#[cfg(target_os = "linux")]
pub(crate) mod managed;
#[cfg(target_os = "linux")]
use galaris_app_file_share::operation_memos;
#[cfg(target_os = "linux")]
pub(crate) mod pdf;
#[cfg(target_os = "linux")]
pub(crate) mod pdf_reader;
#[cfg(target_os = "linux")]
pub(crate) mod pdf_insights;
#[cfg(target_os = "linux")]
mod uploads;
#[cfg(target_os = "linux")]
pub(crate) use managed::ManagedDownload;
#[cfg(target_os = "linux")]
pub(crate) use operation_memos::{
    lock_operation_memos, read_operation_memo, store_conversion_memo,
};
pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    let routes = console_browser::read_routes()
        .merge(personal::routes())
        .merge(console_browser::routes())
        .merge(discovery::routes())
        .merge(indexing::routes())
        .merge(catalogue_resources::routes())
        .merge(media_release::routes());
    #[cfg(target_os = "linux")]
    let routes = routes
        .merge(uploads::routes())
        .merge(downloads::routes())
        .merge(media::routes());
    routes
}

mod file_access;
pub(crate) use file_access::{can_reshare, can_reshare_all, lock_task_access};
mod models;
mod privileges;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    objects: file_access::OBJECTS,
    reconcilers: &[&file_access::REBUILD],
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.file_share")
};
pub(crate) fn normalized_file_locator(path: &str) -> Option<String> {
    let decoded = console_browser::uri::relative_path(path)?;
    (decoded != ".").then(|| console_browser::uri::encode(&decoded, b"/!$&'()*+,;=@:"))
}

pub(crate) const EVENTS: crate::core::websocket::EventPolicy = crate::core::websocket::EventPolicy {
    subject: "file",
    privileges: &["FILE_ACCESS", "FILE_EDIT"],
    explicit_subscription: &["invalidate"],
    allow: |_, actor, action, room, data| {
        Box::pin(async move {
            Ok((action == "invalidate" && room.is_none() && data["recipient"] == actor.user.id)
                .then(|| serde_json::json!({})))
        })
    },
};

pub(crate) const TOOL_INVENTORY: &str = include_str!("tools.json");

pub(crate) mod execution_port;
pub(crate) mod providers;
