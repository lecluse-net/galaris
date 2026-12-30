//! Application entry point for editor sessions and managed installations.
mod deployment;
mod maintenance;
pub(crate) use deployment::routes;

#[cfg(test)]
pub(crate) use maintenance::maintain;
pub(crate) use maintenance::update_editors;

use crate::{
    app::console::{
        BoundConsole, RepositoryTarget,
        Attachment, LegacyRelease, ReleasePayload, StagedRelease,
        ssh::ReadError,
    },
    bridge::vscode,
    core::http::{ApiError, AppState},
    modules::Module,
};
use axum::{extract::Request, response::Response};
use serde_json::Value;
use sqlx::PgConnection;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) const MODULE: Module = Module::new("app.code_server");

pub(crate) struct EditorEndpoint(vscode::EditorEndpoint);

impl EditorEndpoint {
    pub(crate) async fn resolve(
        console: &BoundConsole,
        db: &mut PgConnection,
        state: &AppState,
        id: Uuid,
    ) -> Result<Self, &'static str> {
        vscode::EditorEndpoint::resolve(console, db, state, id).await.map(Self)
    }

    pub(crate) async fn open(self, target: &RepositoryTarget, mode: &str) -> Result<(), &'static str> {
        self.0.open(target, mode).await
    }

    pub(crate) async fn navigate(self, navigation: Value) -> Result<(), &'static str> {
        self.0.navigate(navigation).await
    }

    pub(crate) async fn touch(self) -> Result<(), &'static str> {
        self.0.touch().await
    }

    pub(crate) async fn stop(self) -> Result<(), &'static str> {
        self.0.stop().await
    }

    pub(crate) async fn proxy(
        self,
        relative: String,
        origin: String,
        request: Request,
        shutdown: CancellationToken,
        revoked: impl Future<Output = ()> + Send + 'static,
    ) -> Result<Response, ApiError> {
        self.0.proxy(relative, origin, request, shutdown, revoked).await
    }
}

pub(crate) fn navigation(file: Option<&str>, view: Option<&str>) -> Value {
    vscode::navigation(file, view)
}

pub(crate) fn encode_path(path: &str) -> Result<String, ApiError> {
    vscode::encode_path(path)
}

/// Supply only the editor portion of the shared signed release.
pub(crate) struct Payload;

impl ReleasePayload for Payload {
    fn archive(&self, architecture: &str) -> Result<Attachment, ReadError> {
        vscode::archive(architecture)
    }

    fn prepare(&self, release: StagedRelease<'_>, digest: &[u8; 32]) -> Result<(), ReadError> {
        vscode::prepare(release, digest)
    }

    fn remove_legacy(
        &self, release: LegacyRelease<'_>, token: Option<&str>, force: bool,
    ) -> Result<bool, ReadError> {
        vscode::remove_legacy(release, token, force)
    }
}
