//! Composition of the native Conversation image port with Document and Storage.

use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_conversation::standalone_round::attachment::{
    Access, DOCUMENT_PRIVILEGES, IMAGE_BYTES_LIMIT, Resolution, Resolver, Source,
};
use galaris_database::{Error, Postgres, Transaction, query_scalar};
use galaris_document::attachments;

pub(super) struct ManagedDocumentPng;

impl Resolver for ManagedDocumentPng {
    fn resolve<'a>(&'a self, tx: &'a mut Transaction<'_, Postgres>, access: Access<'a>) -> Resolution<'a> {
        Box::pin(resolve(tx, access))
    }
}

async fn resolve(tx: &mut Transaction<'_, Postgres>, access: Access<'_>) -> Result<Option<Source>, Error> {
    let mut privileged = false;
    for privilege in DOCUMENT_PRIVILEGES {
        if lock_effective_privilege(tx, access.requester, Some(access.role), privilege).await? {
            privileged = true;
            break;
        }
    }
    if !privileged { return Ok(None); }

    // The first cohort is a human-owned Document explicitly shared with the
    // recipient. Pin the mutable ACL rows so a concurrent revoke orders before
    // this check or after the reservation/publication transaction commits.
    let Some(recipient) = attachments::resolve_owned_share(
        &mut **tx, access.requester, access.agent, access.document, access.attachment,
    ).await? else { return Ok(None); };
    if recipient.metadata.media_type != "image/png" {
        return Ok(None);
    }
    // The ordinary parameter applies to this runtime too. Read the current
    // value each time and never widen the round's separately imposed ceiling.
    let raw: Option<Option<String>> = query_scalar(
        "SELECT value FROM public.params WHERE name='PYDANTIC_AI_BINARY_INPUT_MAX_BYTES' FOR SHARE",
    ).fetch_optional(&mut **tx).await?;
    let limit = match raw {
        Some(Some(raw)) => match raw.trim().parse::<usize>() {
            Ok(limit) if (1024..=1_000 * 1024 * 1024).contains(&limit) => limit.min(IMAGE_BYTES_LIMIT),
            _ => return Ok(None),
        },
        _ => IMAGE_BYTES_LIMIT,
    };
    if recipient.file.size != recipient.metadata.size_bytes || !(8..=limit as u64).contains(&recipient.file.size) {
        return Ok(None);
    }
    let file = recipient.file;
    let sha256 = file.expected_sha256().to_owned();
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) {
        return Ok(None);
    }
    Ok(Some(Source { sha256, read: Box::new(move || {
        let bytes = file.read_bounded(limit).ok()?;
        bytes.starts_with(b"\x89PNG\r\n\x1a\n").then_some(bytes)
    }) }))
}
