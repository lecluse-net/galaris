//! Document operations requested by a process under the caller's authority.
use crate::app::process::capabilities::{CANONICAL, CHANGES, DOCUMENT_METADATA};
use crate::core::http::ApiError;

use crate::app::process::resources::provenance::{AUTHORIZE, INFO};
use crate::app::services::native_capabilities::{FILE_INFO, file_delivery_access, require_enabled};

pub(crate) fn subscribe() {
    AUTHORIZE.subscribe(|(tx, agent, uri)| Box::pin(async move {
        let (service, connection) = file_delivery_access(tx, agent).await?;
        require_enabled(tx, service, connection, &FILE_INFO).await?;
        super::work_files::authorize_source(tx, agent, uri).await.map_err(Into::into)
    })).expect("unique document access responder");
    INFO.subscribe(|(tx, agent, uri)| Box::pin(async move {
        let (service, connection) = file_delivery_access(tx, agent).await?;
        require_enabled(tx, service, connection, &FILE_INFO).await?;
        super::work_files::source_info(tx, agent, uri).await.map_err(Into::into)
    })).expect("unique document info responder");
    DOCUMENT_METADATA.subscribe(|(tx, user, role, agent, uri)| {
        Box::pin(super::work_files::process_metadata(tx, user, role, agent, uri))
    }).expect("unique document metadata responder");
    #[cfg(target_os = "linux")]
    crate::app::process::capabilities::MEDIA.subscribe(|(name, declared, prefix, staged)| {
        Box::pin(super::validate_attachment_media(name, declared, prefix, staged))
    }).expect("unique attachment media responder");
    CHANGES.subscribe(|(before, after)| Box::pin(async move {
        tokio::task::spawn_blocking(move || super::line_changes(&before, &after))
            .await.map_err(|_| ApiError::internal())
    })).expect("unique line changes responder");
    CANONICAL.subscribe(|source| Box::pin(async move { super::canonical_data(source) }))
        .expect("unique canonical data responder");
}
