//! Binary document storage stays native even when its editor is withdrawn.
use super::attachment_metadata::upload::storage_error;
use crate::{
    app::plugin,
    core::{
        events::{self, Fact},
        http::ApiError,
        params::stored_value_in,
        storage::{DiskIdentity, FileRegistration, StagedFile, configured_file_root},
        websocket,
    },
};
use axum::http::StatusCode;
use serde_json::json;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) struct Upload {
    file: Uuid,
    stage: StagedFile,
    disk: DiskIdentity,
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid PNG document.")
}

async fn resolve(tx: &mut Tx<'_>, code: &str) -> Result<i32, ApiError> {
    plugin::provider::fence(tx).await?;
    plugin::document_formats(tx)
        .await?
        .into_iter()
        .find(|format| format.code == code)
        .map(|format| format.version)
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "Document editor unavailable."))
}

fn validate(bytes: &[u8]) -> Result<(), ApiError> {
    let capacity = crate::core::allocation_capacity();
    let mut decoder =
        png::Decoder::new_with_limits(std::io::Cursor::new(bytes), png::Limits { bytes: capacity });
    // The source is kept unchanged. Metadata need not be inflated to
    // validate the pixel data and the final PNG chunk.
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let mut reader = decoder.read_info().map_err(|_| invalid())?;
    let info = reader.info();
    let frames = match &info.animation_control {
        None => 1,
        Some(animation) => animation
            .num_frames
            .checked_add(u32::from(info.frame_control.is_none()))
            .ok_or_else(invalid)?,
    };
    let stride = reader
        .output_line_size(info.width)
        .filter(|&size| size <= capacity)
        .ok_or_else(invalid)?;
    let mut row = Vec::new();
    row.try_reserve_exact(stride).map_err(|_| invalid())?;
    row.resize(stride, 0);
    for frame in 0..frames {
        if frame > 0 {
            reader.next_frame_info().map_err(|_| invalid())?;
        }
        while reader.read_row(&mut row).map_err(|_| invalid())?.is_some() {}
    }
    reader.finish().map_err(|_| invalid())?;
    Ok(())
}

impl Upload {
    async fn stage(tx: &mut Tx<'_>, user: i32, bytes: Vec<u8>) -> Result<Self, ApiError> {
        let quota = super::text_edit::source_limit(
            stored_value_in(&mut **tx, "MEMORY_RESOURCE_MAX_BYTES").await?,
        );
        if bytes.len() > quota {
            return Err(invalid());
        }
        let bytes = tokio::task::spawn_blocking(move || {
            validate(&bytes)?;
            Ok::<_, ApiError>(bytes)
        })
        .await
        .map_err(|_| ApiError::internal())??;
        let root = configured_file_root().ok_or_else(ApiError::internal)?;
        let disk = DiskIdentity::select(tx, &root)
            .await
            .map_err(storage_error)?;
        let mut stage = disk.stage(quota as u64).await.map_err(storage_error)?;
        stage.write(&bytes).await.map_err(storage_error)?;
        let file = Uuid::new_v4();
        FileRegistration {
            id: file,
            name: "document.png",
            media_type: "image/png",
            size_bytes: stage.size(),
            sha256: &stage.sha256(),
            created_by: Some(user),
        }
        .register(tx, None)
        .await?;
        Ok(Self { file, stage, disk })
    }

    pub(super) async fn commit(self, tx: Tx<'_>, fact: Fact) -> Result<(), ApiError> {
        self.commit_with_facts(tx, vec![fact]).await
    }

    pub(super) async fn commit_with_facts(
        self,
        tx: Tx<'_>,
        facts: Vec<Fact>,
    ) -> Result<(), ApiError> {
        events::commit_with(tx, facts, move |tx| {
            StagedFile::commit_uploads(tx, [(self.stage, self.disk, self.file)], storage_error)
        })
        .await
    }
}

async fn record(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    agent: Option<i32>,
    topic: &str,
) -> Result<(), ApiError> {
    let notice: serde_json::Value = sqlx::query_scalar(
        "INSERT INTO public.document_revisions
          (id,document_id,revision,provider_code,resource_id,file_id,storage_kind,content_hash,
           document_content_version,content_type,media_type,format_version,filename,title,metadata,author_user_id,author_agent_id)
         SELECT $2,id,revision,provider_code,resource_id,file_id,storage_kind,content_hash,
                true,content_type,media_type,format_version,filename,title,metadata,$3,$4
         FROM public.documents WHERE id=$1
         RETURNING jsonb_build_object('id',document_id,'node_kind','document','revision',revision,'media_type',media_type)"
    ).bind(id).bind(Uuid::new_v4()).bind(agent.is_none().then_some(user)).bind(agent)
        .fetch_one(&mut **tx).await?;
    websocket::notify(tx, topic, None, notice).await?;
    Ok(())
}

pub(super) async fn create(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    owner: Option<i32>,
    agent: Option<i32>,
    title: &str,
    folder: &str,
    code: &str,
) -> Result<Upload, ApiError> {
    let version = resolve(tx, code).await?;
    let bytes = tokio::task::spawn_blocking(|| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(960, 640)
            .write_to(&mut out, image::ImageFormat::Png)
            .map_err(|_| ApiError::internal())?;
        Ok::<_, ApiError>(out.into_inner())
    })
    .await
    .map_err(|_| ApiError::internal())??;
    let upload = Upload::stage(tx, user, bytes).await?;
    let share = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.share_configs(id,resource_kind,created_by) VALUES($1,'document',$2)",
    )
    .bind(share)
    .bind(user)
    .execute(&mut **tx)
    .await?;
    let metadata = if folder.is_empty() {
        json!({})
    } else {
        json!({"document_path":folder})
    };
    sqlx::query(
        "INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,owner_agent_id,
           document_format,format_version,provider_code,resource_id,file_id,storage_kind,content_type,media_type,
           filename,content_hash,size_bytes,metadata,created_by)
         VALUES($1,$2,'document',$3,$4,$5,$6,$7,'native',$8::uuid::text,$8,'file','binary','image/png',
                'document.png',$9,$10,$11,$12)"
    ).bind(id).bind(share).bind(title).bind(owner).bind(agent).bind(code).bind(version)
        .bind(upload.file).bind(upload.stage.sha256()).bind(upload.stage.size() as i64)
        .bind(metadata).bind(user).execute(&mut **tx).await?;
    record(tx, id, user, agent, "document.create").await?;
    Ok(upload)
}

pub(super) async fn revise(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    agent: Option<i32>,
    code: &str,
    bytes: Vec<u8>,
) -> Result<Upload, ApiError> {
    let version = resolve(tx, code).await?;
    let upload = Upload::stage(tx, user, bytes).await?;
    let changed = sqlx::query(
        "UPDATE public.documents SET resource_id=$2::uuid::text,file_id=$2,content_hash=$3,
         size_bytes=$4,revision=revision+1,lock_version=lock_version+1,updated_at=now()
         WHERE id=$1 AND document_format=$5 AND format_version=$6 AND storage_kind='file'
           AND provider_code='native' AND content_type='binary' AND media_type='image/png'",
    )
    .bind(id)
    .bind(upload.file)
    .bind(upload.stage.sha256())
    .bind(upload.stage.size() as i64)
    .bind(code)
    .bind(version)
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Incompatible document format.",
        ));
    }
    record(tx, id, user, agent, "document.update").await?;
    Ok(upload)
}

#[cfg(test)]
mod tests {
    #[test]
    fn png_validation_reads_wide_rows_and_all_frames_including_a_default_image() {
        for separate in [false, true] {
            let mut input = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut input, 2049, 1);
                encoder.set_animated(2, 0).unwrap();
                encoder.set_sep_def_img(separate).unwrap();
                let mut writer = encoder.write_header().unwrap();
                for index in 0..(2 + u8::from(separate)) {
                    writer.write_image_data(&vec![index; 2049]).unwrap();
                }
                writer.finish().unwrap();
            }
            assert!(super::validate(&input).is_ok());
            input.truncate(input.len() / 2);
            assert!(super::validate(&input).is_err());
        }
    }
}
