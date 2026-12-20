//! Personal display preferences and explicit links. Links never grant access.
use super::*;
use crate::{app::{process,work},core::authorize};
use uuid::Uuid;

/// COPYUID is the provider's evidence for the new identity. Only the private
/// links move. Reading them still requires access to the destination and to
/// each Work or Process. Never match mail by subject or Message-ID.
pub(in crate::bridge::mail) async fn follow_move(
    db: &mut sqlx::PgConnection,
    connection: i32,
    source: &str,
    target: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH moved AS (
            DELETE FROM public.mail_activity_links
            WHERE connection_id=$1 AND message_ref=$2
            RETURNING id,connection_id,user_id,work_id,run_id
         )
         INSERT INTO public.mail_activity_links(id,connection_id,user_id,message_ref,work_id,run_id)
         SELECT id,connection_id,user_id,$3,work_id,run_id FROM moved
         ON CONFLICT DO NOTHING",
    )
    .bind(connection)
    .bind(source)
    .bind(target)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn preferences(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap, Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let mut scope = Access::lock(&state,&actor,&headers,false).await?;
    scope.selected(id).await?;
    let item = sqlx::query_as::<_,(i32,String)>("SELECT revision,payload FROM public.mail_preferences
         WHERE connection_id=$1 AND user_id=$2").bind(id).bind(actor.user.id)
         .fetch_optional(&mut *scope.tx).await?;
    let Some((revision,encrypted)) = item else { return Ok(Json(json!({"revision":0,"settings":{}}))) };
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let raw = key.decrypt(&encrypted).map_err(|_|ApiError::internal())?;
    let settings: Value = serde_json::from_str(&raw).map_err(|_|ApiError::internal())?;
    Ok(Json(json!({"revision":revision,"settings":settings})))
}

#[derive(Deserialize)]
pub(super) struct Preferences {
    revision: i32,
    settings: Value,
}

pub(super) async fn save(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap, Path(id): Path<i32>,
    Json(input): Json<Preferences>,
) -> Result<Json<Value>,ApiError> {
    actor.require_web_session(&headers)?;
    let mut scope = Access::lock(&state,&actor,&headers,false).await?;
    scope.selected(id).await?;
    let raw = input.settings.to_string();
    if !input.settings.is_object() || raw.len()>256_000 {
        return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY,"Invalid mail settings"));
    }
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let query = if input.revision == 0 {
        "INSERT INTO public.mail_preferences (connection_id,user_id,payload,revision,id)
         VALUES ($1,$2,$3,1,$4) ON CONFLICT DO NOTHING RETURNING revision"
    } else {
        "UPDATE public.mail_preferences SET payload=$3,revision=revision+1
         WHERE connection_id=$1 AND user_id=$2 AND revision=$4 RETURNING revision"
    };
    let write = sqlx::query_scalar::<_,i32>(query).bind(id).bind(actor.user.id).bind(key.encrypt(&raw));
    let write = if input.revision==0 { write.bind(Uuid::new_v4()) } else { write.bind(input.revision) };
    let revision = write.fetch_optional(&mut *scope.tx).await?
        .ok_or_else(||ApiError::new(StatusCode::CONFLICT,"Mail preferences changed"))?;
    scope.tx.commit().await?;
    Ok(Json(json!({"revision":revision})))
}

#[derive(Deserialize)]
pub(super) struct Target { message_ref: String }
#[derive(Deserialize)]
pub(super) struct Link {
    message_ref: String,
    work_id: Option<Uuid>,
    run_id: Option<Uuid>,
}

async fn visible(
    state:&AppState, actor:&Actor, headers:&HeaderMap, id:i32, reference:&str,
    link:Option<&Link>,
) -> Result<Vec<Value>,ApiError> {
    actor.require_web_session(headers)?;
    let mailbox = search::mailbox(reference).map_err(|_| unavailable())?;
    let mut scope = Access::lock(state,actor,headers,false).await?;
    let (account,owner) = scope.selected(id).await?;
    if !account.allowed.is_empty() && !account.allowed.contains(&mailbox) { return Err(unavailable()); }
    let keys = scope.read_keys(id,&account,owner,&mailbox,Some(reference)).await?;
    let mut scope = Access::lock(state,actor,headers,false).await?;
    scope.recheck(id,&account,owner,&keys).await?;
    let db = &mut scope.tx;
    let user = actor.user.id;
    let grants = authorize::lock_granted_codes_in(db,user,actor.role_id,
        &["WORK_ACCESS","WORK_EDIT","AGENT_MANAGE_ALL","PROCESS_READ","PROCESS_ADMIN"]).await?;
    let (works,runs): (Vec<Uuid>,Vec<Uuid>) = if let Some(item) = link {
        if item.work_id.is_some()==item.run_id.is_some() { return Err(unavailable()); }
        (item.work_id.into_iter().collect(),item.run_id.into_iter().collect())
    } else {
        sqlx::query_as("SELECT coalesce(array_agg(work_id) FILTER (WHERE work_id IS NOT NULL),'{}'),
            coalesce(array_agg(run_id) FILTER (WHERE run_id IS NOT NULL),'{}')
            FROM public.mail_activity_links WHERE user_id=$1 AND connection_id=$2 AND message_ref=$3")
            .bind(user).bind(id).bind(reference).fetch_one(&mut **db).await?
    };
    let mut entries = vec![];
    let mut authorized = vec![];
    if !works.is_empty() && (grants.contains("WORK_ACCESS") || grants.contains("WORK_EDIT")) {
        (authorized,entries) = work::requested_mail_operations(db,&works,user,grants.contains("AGENT_MANAGE_ALL"))
            .await?.into_iter().unzip();
    }
    entries.extend(process::visible_mail_runs(db,actor,&authorized,&runs).await?);
    if let Some(item) = link {
        if entries.is_empty() { return Err(unavailable()); }
        sqlx::query("INSERT INTO public.mail_activity_links(id,connection_id,user_id,message_ref,work_id,run_id)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING")
            .bind(Uuid::new_v4()).bind(id).bind(user).bind(reference).bind(item.work_id).bind(item.run_id)
            .execute(&mut **db).await?;
    }
    scope.tx.commit().await?;
    Ok(entries)
}

pub(super) async fn activity(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap, Path(id): Path<i32>, Query(q): Query<Target>,
) -> Result<Json<Vec<Value>>,ApiError> {
    Ok(Json(visible(&state,&actor,&headers,id,&q.message_ref,None).await?))
}

pub(super) async fn link(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap, Path(id): Path<i32>, Json(item): Json<Link>,
) -> Result<StatusCode,ApiError> {
    visible(&state,&actor,&headers,id,&item.message_ref,Some(&item)).await?;
    Ok(StatusCode::NO_CONTENT)
}
