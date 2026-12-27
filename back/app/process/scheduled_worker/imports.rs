//! Copy one selected source at a time. Never hold a Process transaction
//! during a provider transfer. A second worker may observe the same pending
//! cursor, but only the owner of the locked current position can publish.
use super::{Next, Run};
use crate::{
    app::{
        agent, file_share,
        process::{native_launch, scheduled_admission},
        services::native_capabilities,
    },
    core::{
        http::{ApiError, AppState},
        storage::{self, DiskIdentity, StagedFile},
        user::Actor,
    },
};
use futures_util::StreamExt;
use sqlx::{PgPool, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) fn pending(run: &Run) -> Option<usize> {
    let snapshot = &run.launch_snapshot;
    if snapshot["native_import"] != true {
        return None;
    }
    let position = run.engine_metadata["native"]["imported"]
        .as_u64()
        .unwrap_or_default() as usize;
    snapshot["files"].get(position).map(|_| position)
}

async fn authorized(tx: &mut Tx<'_>, run: &Run) -> Result<Option<i32>, sqlx::Error> {
    let agent = run.launcher_agent_id;
    let snapshot = &run.launch_snapshot;
    let Some(owner) = agent::lock_active_manager(tx, agent).await? else {
        return Ok(None);
    };
    let allowed = if snapshot["http_dispatch_runtime"] == "rust" {
        snapshot["native_work_requester"] == owner
            && native_launch::still_allowed(tx, run.id, snapshot, true).await?
    } else {
        snapshot["mcp_dispatch_runtime"] == "rust"
            && snapshot["import_owner"] == owner
            && scheduled_admission::visible_definition(tx, agent, run.process_id, false)
                .await?
                .is_some_and(|row| {
                    row.engine == "galaris" && snapshot["workflow_id"] == row.workflow
                })
            && native_capabilities::file_delivery_access(tx, agent)
                .await
                .is_ok()
    };
    Ok(allowed.then_some(owner))
}

struct Transfer {
    bytes: StagedFile,
    name: String,
    media: String,
}

async fn receive(state: &AppState, run: &Run, uri: &str) -> Result<Transfer, ApiError> {
    let mut tx = state.pool.begin().await?;
    let owner = authorized(&mut tx, run)
        .await?
        .ok_or_else(ApiError::internal)?;
    let snapshot = &run.launch_snapshot;
    let actor = if snapshot["http_dispatch_runtime"] == "rust" {
        Some(Actor {
            user: crate::core::user::profile(&mut *tx, owner).await?,
            role_id: serde_json::from_value(snapshot["http_role_id"].clone())
                .map_err(|_| ApiError::internal())?,
            web_session: false,
            session_family: None,
            auth_version: 0,
            api_token_label: None,
            api_token_hash: None,
        })
    } else {
        None
    };
    let root = storage::configured_file_root().ok_or_else(ApiError::internal)?;
    let (disk, limit) = DiskIdentity::select_with_limit(&mut tx, &root)
        .await
        .map_err(|_| ApiError::internal())?;
    tx.commit().await?;
    let (info, response) = Box::pin(file_share::process_source(
        state,
        actor.as_ref(),
        run.launcher_agent_id,
        uri,
    ))
    .await?;
    let name = info["name"]
        .as_str()
        .unwrap_or("file")
        .chars()
        .take(512)
        .collect::<String>();
    let name = storage::display_name(&name).unwrap_or_else(|| "file".to_owned());
    let media = info["media_type"]
        .as_str()
        .and_then(file_share::managed::usable_media_type)
        .unwrap_or("application/octet-stream")
        .to_owned();
    let mut bytes = disk
        .stage(storage::parse_resource_limit(limit) as u64)
        .await
        .map_err(|_| ApiError::internal())?;
    let mut stream = response.into_body().into_data_stream();
    while let Some(chunk) = stream.next().await {
        bytes
            .write(&chunk.map_err(|_| ApiError::internal())?)
            .await
            .map_err(|_| ApiError::internal())?;
    }
    Ok(Transfer { bytes, name, media })
}

pub(super) async fn import(
    pool: &PgPool,
    key: Option<&super::Encryption>,
    run: Box<Run>,
    position: usize,
    stop: CancellationToken,
) -> Result<Next, sqlx::Error> {
    let state = AppState {
        pool: pool.clone(),
        encryption: key.cloned().map(std::sync::Arc::new),
        secure_cookies: true,
        shutdown: stop,
    };
    let reference = &run.launch_snapshot["files"][position];
    let source = reference["uri"].as_str().unwrap_or_default();
    // Only the read is interruptible. Once publication starts, keep the
    // rollout permit and let the locked transaction settle.
    let transfer = tokio::select! {
        biased;
        _ = state.shutdown.cancelled() => return Ok(Next::Release),
        result = Box::pin(receive(&state, &run, source)) => result,
    };
    let mut tx = pool.begin().await?;
    let current = sqlx::query_scalar::<_, bool>(
        "SELECT launch_snapshot=$2 AND launcher_agent_id=$3 AND process_id=$4
                 AND coalesce(engine_metadata#>>'{native,imported}','0')=$5
         FROM public.process_runs WHERE id=$1 AND status IN ('queued','running')
           AND deleted_at IS NULL AND finished_at IS NULL
           AND engine_metadata#>'{native,cancel_requested}' IS DISTINCT FROM 'true'::jsonb
           AND (engine_metadata#>'{native,paused}' IS DISTINCT FROM 'true'::jsonb
             OR engine_metadata#>'{native,step_pending}'='true'::jsonb)
         FOR UPDATE",
    )
    .bind(run.id)
    .bind(&run.launch_snapshot)
    .bind(run.launcher_agent_id)
    .bind(run.process_id)
    .bind(position.to_string())
    .fetch_optional(&mut *tx)
    .await?;
    if current != Some(true) {
        return Ok(Next::Release);
    }
    let root = storage::configured_file_root();
    let live = if let Some(root) = root {
        DiskIdentity::select_with_limit(&mut tx, &root).await.ok()
    } else {
        None
    };
    if let (Ok(transfer), Some((disk, limit)), Some(user), Some(file), Some(uri), Ok(index)) = (
        transfer,
        live,
        authorized(&mut tx, &run).await?,
        reference["attachment_id"]
            .as_str()
            .and_then(|id| id.parse::<Uuid>().ok()),
        reference["attachment_uri"].as_str(),
        i32::try_from(position),
    ) && transfer.bytes.size() <= storage::parse_resource_limit(limit) as u64
        && uri == format!("galaris://processes/runs/{}/attachments/{file}", run.id)
    {
        transfer
            .bytes
            .register(
                &mut tx,
                file,
                &transfer.name,
                &transfer.media,
                Some(user),
                Some(uri),
            )
            .await?;
        sqlx::query(
            "INSERT INTO public.process_run_files(id,run_id,file_id,uri,name,description,origin_uri,position,created_by)
             VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,$8)"
        ).bind(run.id).bind(file).bind(uri).bind(&transfer.name).bind(reference["description"].as_str())
            .bind(source).bind(index).bind(user).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE public.process_runs
            SET engine_metadata=jsonb_set(engine_metadata,'{native,imported}',to_jsonb($2::bigint)),
                updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(run.id)
        .bind(i64::from(index) + 1)
        .execute(&mut *tx)
        .await?;
        StagedFile::commit_uploads(tx, [(transfer.bytes, disk, file)], |error| match error {
            storage::DiskError::Database(cause) => cause,
            _ => sqlx::Error::Protocol("Could not publish a Process attachment".to_owned()),
        })
        .await?;
        return Ok(Next::Ready);
    }
    let next = super::fail(&mut tx, run.id, "process_attachment_unavailable").await?;
    tx.commit().await?;
    Ok(next)
}
