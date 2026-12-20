//! Copy-out to an immutable internal Chat attachment. The message, alias,
//! registration and Work receipt become visible together at commit.
use super::*;
use crate::{
    app::messenger::native_resources::files::{attachment, capacity},
    core::storage::{DiskIdentity, StagedFile, configured_file_root},
};
use serde_json::json;
use sha2::{Digest, Sha256};

pub(crate) struct Pending {
    stage: StagedFile,
    disk: DiskIdentity,
    file: Uuid,
}
impl Pending {
    pub(crate) async fn publish(self) -> Result<(), InferenceError> {
        self.stage
            .publish(self.disk, self.file)
            .await
            .map_err(|_| STORAGE)
    }
}

impl Send {
    pub(crate) async fn copy_json(
        &self,
        tx: &mut Tx<'_>,
        room: String,
        source: &str,
        note: String,
        verify: bool,
        french: bool,
    ) -> Result<(Value, Option<Pending>), InferenceError> {
        let (name, content) = crate::app::document::work_files::export_data(
            tx,
            self.agent,
            self.requester,
            self.work,
            source,
        )
        .await?;
        self.attach(tx, room, name, Some(source), note, verify, french, &content, None).await
    }

    pub(crate) async fn voice_message(
        &self,
        tx: &mut Tx<'_>,
        room: Uuid,
        french: bool,
        audio: &[u8],
        receipt: Option<&Value>,
    ) -> Result<(Value, Option<Pending>), InferenceError> {
        self.attach(tx, room.to_string(), "voice-message.mp3".into(), None, String::new(),
            receipt.is_some(), french, audio, receipt).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn attach(
        &self,
        tx: &mut Tx<'_>,
        room: String,
        name: String,
        source: Option<&str>,
        note: String,
        verify: bool,
        french: bool,
        content: &[u8],
        receipt: Option<&Value>,
    ) -> Result<(Value, Option<Pending>), InferenceError> {
        let root = configured_file_root().ok_or(DENIED)?;
        let mime = if source.is_some() { "application/json" } else { "audio/mpeg" };
        let (size, digest): (i64, [u8; 32]) = if let Some(value) = receipt {
            let hash = hex::decode(value["sha256"].as_str().ok_or(DENIED)?).map_err(|_| DENIED)?;
            (value["size"].as_i64().filter(|n| *n > 0).ok_or(DENIED)?, hash.try_into().map_err(|_| DENIED)?)
        } else {
            (content.len() as i64, Sha256::digest(content).into())
        };
        let file = Uuid::new_v5(
            &self.operation,
            format!("chat-copy:{}:{}", self.attempt, self.work).as_bytes(),
        );
        let caption = if note.trim().is_empty() {
            name.clone()
        } else {
            note
        };
        let (target, message) = self
            .publish(
                tx,
                Arguments {
                    room_id: room,
                    message: caption,
                },
                verify,
            )
            .await?;
        let uri = target.file_uri(file);
        let disk = DiskIdentity::select(tx, &root).await.map_err(|_| STORAGE)?;
        let pending = if verify {
            let item = attachment(tx, target.room_id, file, self.requester, Some(self.agent), None)
                .await
                .map_err(|_| STORAGE)?
                .ok_or(DENIED)?;
            let bound=sqlx::query_scalar::<_,bool>("SELECT true FROM public.messenger_message_files WHERE message_id=$1 AND file_id=$2 AND position=0 FOR SHARE")
                .bind(message).bind(file).fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?;
            if item.name != name
                || item.size != size
                || item.sha256 != hex::encode(digest)
                || item.mime_type != mime
                || bound != Some(true)
                || !disk
                    .verify(file, size as usize, digest)
                    .await
                    .map_err(|_| DENIED)?
            {
                return Err(DENIED);
            }
            None
        } else {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('chat.upload.capacity',0))")
                .execute(&mut **tx)
                .await
                .map_err(|_| STORAGE)?;
            let (limit, available) = capacity(tx).await.map_err(|_| STORAGE)?;
            if size as u64 > limit.min(available) {
                return Err(InferenceError::BudgetExhausted);
            }
            let mut stage = disk.stage(size as u64).await.map_err(|_| STORAGE)?;
            stage.write(content).await.map_err(|_| STORAGE)?;
            stage.register(tx, file, &name, mime, None, Some(&uri))
                .await
                .map_err(|_| STORAGE)?;
            native_input::attach_stored_files(tx, message, self.connection, &[file])
                .await
                .map_err(|_| STORAGE)?;
            Some(Pending { stage, disk, file })
        };
        let message = if french {
            format!("Fichier envoyé : {name} ({size} octets) · {uri}")
        } else {
            format!("Sent {name} ({size} bytes) · {uri}")
        };
        let mut result = json!({"message":message,"name":name,"size":size,"uri":uri});
        if let Some(source) = source {
            result["source_uri"] = json!(source);
        } else {
            result["sha256"] = json!(hex::encode(digest));
        }
        Ok((result, pending))
    }
}
