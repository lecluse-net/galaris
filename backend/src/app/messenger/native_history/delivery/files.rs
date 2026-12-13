//! Copy-out to an immutable internal Chat attachment. The message, alias,
//! registration and Work receipt become visible together at commit.
use super::*;
use crate::{
    app::messenger::native_resources::files::{attachment, capacity},
    core::storage::{DiskIdentity, StagedFile, configured_file_root, file_key},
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
        let root = configured_file_root().ok_or(DENIED)?;
        let size = content.len() as i64;
        let digest: [u8; 32] = Sha256::digest(&content).into();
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
            let item = attachment(tx, target.room_id, file, None)
                .await
                .map_err(|_| STORAGE)?
                .ok_or(DENIED)?;
            let bound=sqlx::query_scalar::<_,bool>("SELECT true FROM public.messenger_message_files WHERE message_id=$1 AND file_id=$2 AND position=0 FOR SHARE")
                .bind(message).bind(file).fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?;
            if item.name != name
                || item.size != size
                || item.sha256 != hex::encode(digest)
                || item.mime_type != "application/json"
                || bound != Some(true)
                || !disk
                    .verify(file, content.len(), digest)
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
            stage.write(&content).await.map_err(|_| STORAGE)?;
            let disk = DiskIdentity::select(tx, &root).await.map_err(|_| STORAGE)?;
            sqlx::query("INSERT INTO public.files(id,name,original_name,media_type,size_bytes,sha256,backend,storage_key)
                VALUES($1,$2,$2,'application/json',$3,$4,'disk',$5)").bind(file).bind(&name).bind(size).bind(stage.sha256()).bind(file_key(file))
                .execute(&mut **tx).await.map_err(|_|STORAGE)?;
            sqlx::query("INSERT INTO public.messenger_files(id,connection_id,name,mime_type,size_bytes,kind)
                VALUES($1,$2,$3,'application/json',$4,'other')").bind(file).bind(self.connection).bind(&name).bind(size)
                .execute(&mut **tx).await.map_err(|_|STORAGE)?;
            sqlx::query("INSERT INTO public.messenger_message_files(message_id,position,file_id) VALUES($1,0,$2)")
                .bind(message).bind(file).execute(&mut **tx).await.map_err(|_|STORAGE)?;
            sqlx::query(
                "INSERT INTO public.file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)",
            )
            .bind(file)
            .bind(&uri)
            .execute(&mut **tx)
            .await
            .map_err(|_| STORAGE)?;
            Some(Pending { stage, disk, file })
        };
        let message = if french {
            format!("Fichier envoyé : {name} ({size} octets) · {uri}")
        } else {
            format!("Sent {name} ({size} bytes) · {uri}")
        };
        Ok((
            json!({"message":message,"name":name,"size":size,"uri":uri,"source_uri":source}),
            pending,
        ))
    }
}
