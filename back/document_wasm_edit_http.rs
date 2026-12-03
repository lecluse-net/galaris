//! Dispatch a binary editor save through the signed registry and Storage.

use std::io::Write;

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use galaris_database::{Connection, Postgres, Transaction};
use galaris_document::{
    formats::Registry,
    standalone_wasm_edit::{self as documents, Approved, Fence, Locked, Rejection},
};
use galaris_plugin::document_projection::{MAX_DOCUMENT_INPUT_BYTES, Selection, read_for_mutation};
use galaris_storage::managed_write::{self, Accepted, Cause, FileMetadata, Prepared};
use galaris_user::access::AccessIdentity;
use serde_json::Value;

use super::{Context, authorize_edit, limit, problem, stage_edit, unavailable};

const FILE_ROOT: &str = "/data/files";

pub(super) async fn save(
    ctx: Context,
    headers: HeaderMap,
    caller: AccessIdentity,
    document: String,
    agent: Option<i32>,
    raw: Value,
    initial_limit: usize,
) -> Result<Value, Response> {
    let maximum = initial_limit.min(MAX_DOCUMENT_INPUT_BYTES);
    let documents::Input { bytes, fence } =
        documents::Request::from_json(raw, maximum).map_err(rejection)?;
    let mut tx = ctx.writer.begin().await.map_err(|_| unavailable())?;
    let actor = authorize_edit(&mut tx, &ctx.api, &headers, &caller, agent).await?;
    let locked = documents::lock(&mut tx, actor, &document, &fence)
        .await
        .map_err(|_| unavailable())?
        .map_err(rejection)?;
    let releases = read_for_mutation(&mut tx, &ctx.policy, &ctx.revocations, Selection::All)
        .await
        .map_err(|_| unavailable())?;
    tx.commit().await.map_err(|_| unavailable())?;

    let format = locked.format().clone();
    let (approved, bytes) = tokio::task::spawn_blocking(move || {
        let registry = Registry::from_supported_releases(
            releases
                .into_iter()
                .map(|release| release.into_iter().map(super::super::bind).collect())
                .collect(),
        );
        documents::qualify(registry, format, &bytes).map(|approved| (approved, bytes))
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(rejection)?;
    if locked.unchanged(&approved) {
        // A no-op still needs current authorization and an active codec, but
        // it must not allocate a file or publish a revision or a wakeup.
        let mut tx = ctx.writer.begin().await.map_err(|_| unavailable())?;
        let current = check_live(
            &mut tx, &ctx, &headers, &caller, &document, agent, &fence, &approved,
        )
        .await?;
        if !current.unchanged(&approved) {
            return Err(rejection(Rejection::LockConflict));
        }
        let current = documents::unchanged(&mut tx, &document)
            .await
            .map_err(|_| unavailable())?;
        tx.commit().await.map_err(|_| unavailable())?;
        return Ok(current);
    }

    let filename = locked.filename().map_err(|_| unavailable())?;
    let name = if filename.is_empty()
        || matches!(filename, "." | "..")
        || filename.contains(['/', '\\'])
        || filename.chars().any(char::is_control)
    {
        "document-source".into()
    } else {
        filename.to_owned()
    };
    let file_metadata = FileMetadata {
        name,
        media_type: approved.format.media_type.clone(),
        created_by: Some(caller.user_id),
    };
    let staged = tokio::task::spawn_blocking(move || {
        let mut staged = tempfile::tempfile_in(FILE_ROOT)?;
        staged.write_all(&bytes)?;
        Ok::<_, std::io::Error>(staged)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    let prepared = Prepared::read(staged, maximum as u64)
        .await
        .map_err(|fault| match fault {
            managed_write::Fault::TooLarge => rejection(Rejection::TooLarge),
            _ => unavailable(),
        })?;
    let outcome = managed_write::publish(
        ctx.writer.clone(),
        FILE_ROOT.into(),
        prepared,
        file_metadata,
        move |db, file| {
            Box::pin(async move {
                let mut tx = db.begin().await.map_err(|_| unavailable())?;
                let current = check_live(
                    &mut tx, &ctx, &headers, &caller, &document, agent, &fence, &approved,
                )
                .await?;
                if file.size > limit(&mut tx).await? as u64 {
                    return Err(rejection(Rejection::TooLarge));
                }
                let saved =
                    documents::save(&mut tx, &document, caller.user_id, current, approved, file)
                        .await
                        .map_err(|_| unavailable())?
                        .map_err(rejection)?;
                stage_edit(&mut tx, &document, saved.lock_version).await?;
                tx.commit().await.map_err(|_| unavailable())?;
                Ok::<_, Response>(Accepted {
                    value: saved.metadata,
                    alias: Some(format!(
                        "document://{document}/content-revisions/{}",
                        saved.revision
                    )),
                })
            })
        },
    )
    .await;
    match outcome {
        Ok(receipt) => Ok(receipt.value),
        Err(failure) => match failure.cause {
            Cause::Rejected(rejection) => Err(rejection),
            Cause::CommitUnknown(_) => Err(problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "Document save outcome is unknown. Reload the current revision before retrying.",
            )),
            Cause::Storage(_) => Err(unavailable()),
        },
    }
}

async fn check_live(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &Context,
    headers: &HeaderMap,
    caller: &AccessIdentity,
    document: &str,
    agent: Option<i32>,
    fence: &Fence,
    approved: &Approved,
) -> Result<Locked, Response> {
    let actor = authorize_edit(tx, &ctx.api, headers, caller, agent).await?;
    let current = documents::lock(tx, actor, document, fence)
        .await
        .map_err(|_| unavailable())?
        .map_err(rejection)?;
    if *current.format() != approved.format {
        return Err(rejection(Rejection::FormatConflict));
    }
    let qualified = read_for_mutation(
        tx,
        &ctx.policy,
        &ctx.revocations,
        Selection::Digest(&approved.archive_digest),
    )
    .await
    .map_err(|_| unavailable())?;
    if !qualified.iter().flatten().any(|codec| {
        codec.code == approved.format.code
            && codec.media_type == approved.format.media_type
            && codec.format_version == approved.format.version
    }) {
        return Err(rejection(Rejection::FormatConflict));
    }
    Ok(current)
}

fn rejection(rejection: Rejection) -> Response {
    match rejection {
        Rejection::Missing => problem(StatusCode::NOT_FOUND, "Document not found."),
        Rejection::Denied => problem(StatusCode::FORBIDDEN, "Document access denied"),
        Rejection::Unsupported => problem(
            StatusCode::NOT_IMPLEMENTED,
            "This binary Document cannot be edited here",
        ),
        Rejection::TooLarge => problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Document content exceeds its byte limit",
        ),
        Rejection::Invalid(reason) => problem(StatusCode::UNPROCESSABLE_ENTITY, reason),
        Rejection::FormatConflict => problem(
            StatusCode::CONFLICT,
            "This document format requires a compatible active editor",
        ),
        Rejection::LockConflict => problem(
            StatusCode::CONFLICT,
            "The document changed while it was being edited; reload and retry.",
        ),
        Rejection::RevisionConflict { expected, current } => problem(
            StatusCode::CONFLICT,
            &format!(
                "Document revision conflict: expected {expected}, current revision is {current}."
            ),
        ),
    }
}
