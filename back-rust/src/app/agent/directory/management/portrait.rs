//! An approval pins both the source bytes and the destination portrait.
use super::*;
use crate::app::{
    agent::{avatar, directory::profile},
    file_share::managed,
};
use crate::core::storage::{configured_file_root, read_immutable_file};
use sha2::{Digest, Sha256};

pub(super) enum Source {
    Portrait(i32),
    File(uuid::Uuid),
    Attachment(uuid::Uuid, uuid::Uuid),
}

impl Source {
    pub(super) fn parse(args: &Value) -> Result<Self, InferenceError> {
        let uri = args["uri"].as_str().ok_or(INVALID)?;
        if let Some(file) = managed::file_id(uri) {
            return Ok(Self::File(file));
        }
        if let Some((doc, file)) = crate::app::file_share::attachment_ids(uri) {
            return Ok(Self::Attachment(doc, file));
        }
        let agent = uri
            .strip_prefix("galaris://agent/")
            .and_then(|v| v.strip_suffix("/avatar"))
            .and_then(|v| v.parse::<i32>().ok())
            .filter(|id| *id > 0 && uri == format!("galaris://agent/{id}/avatar"))
            .ok_or(INVALID)?;
        Ok(Self::Portrait(agent))
    }

    pub(super) async fn digest(
        &self,
        tx: &mut Tx<'_>,
        caller: i32,
        manager: i32,
    ) -> Result<String, InferenceError> {
        match self {
            Self::Portrait(id)=>{
                profile::resource(tx,caller,*id).await?;
                sqlx::query_scalar("SELECT encode(sha256(avatar),'hex') FROM public.agents
                WHERE id=$1 AND deleted_at IS NULL AND octet_length(avatar) BETWEEN 1 AND $2 FOR SHARE")
                    .bind(id).bind(avatar::MAX_BYTES as i32).fetch_optional(&mut **tx).await
            }
            Self::Attachment(doc,id)=>{
                let entry=crate::app::document::lock_owned_image(tx,*doc,*id,caller,manager,None)
                    .await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
                if entry.size_bytes > avatar::MAX_BYTES as u64 {return Err(INVALID)}
                sqlx::query_scalar("SELECT sha256 FROM public.files WHERE id=$1")
                    .bind(id).fetch_optional(&mut **tx).await
            }
            Self::File(id)=>managed::owned_digest(tx,caller,*id,avatar::MAX_BYTES).await,
        }.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)
    }

    pub(super) async fn normalized(
        &self,
        tx: &mut Tx<'_>,
        expected: &Value,
    ) -> Result<Vec<u8>, InferenceError> {
        // The referenced rows are locked by reference_state in this transaction.
        let bytes: Vec<u8> = match self {
            Self::Portrait(id) => {
                sqlx::query_scalar("SELECT avatar FROM public.agents WHERE id=$1")
                    .bind(id)
                    .fetch_one(&mut **tx)
                    .await
                    .map_err(|_| InferenceError::Storage)?
            }
            Self::File(id) | Self::Attachment(_, id) => read_immutable_file(
                tx,
                &configured_file_root().ok_or(InferenceError::Storage)?,
                *id,
            )
            .await
            .map_err(|_| InferenceError::Forbidden)?,
        };
        tokio::task::spawn_blocking(move || {
            (
                hex::encode(Sha256::digest(&bytes)),
                avatar::normalize(&bytes),
            )
        })
        .await
        .map_err(|_| InferenceError::Storage)
        .and_then(|(digest, image)| {
            if expected == &digest {
                image.ok_or(INVALID)
            } else {
                Err(InferenceError::Forbidden)
            }
        })
    }
}
