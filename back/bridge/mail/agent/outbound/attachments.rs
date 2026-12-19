//! An outbound copy must originate in this Work, even if the owner can read
//! another Work's private Data. Repeat this export on approval and on replay.
use super::*;

pub(in crate::bridge::mail) struct Attachment {
    pub name: String,
    pub content: Vec<u8>,
}

impl Attachment {
    pub fn metadata(&self) -> Value {
        json!({"filename":self.name,"media_type":"application/json","size":self.content.len()})
    }
    pub fn fingerprint(&self) -> Value {
        json!({"filename":self.name,"media_type":"application/json","sha256":hex::encode(Sha256::digest(&self.content))})
    }
}

pub(in crate::bridge::mail) fn limit(
    settings: &Value,
    name: &str,
    default: usize,
    maximum: usize,
) -> Result<usize, InferenceError> {
    let value = match &settings[name] {
        Value::Null => default,
        Value::Number(v) => v.as_u64().ok_or(DENY)? as usize,
        Value::String(v) => v.trim().parse().map_err(|_| DENY)?,
        _ => return Err(DENY),
    };
    (1..=maximum)
        .contains(&value)
        .then(|| value * 1024 * 1024)
        .ok_or(DENY)
}

pub(super) async fn export(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    work: Option<Uuid>,
    uris: &[String],
    settings: &Value,
) -> Result<Vec<Attachment>, InferenceError> {
    if uris.is_empty() {
        return Ok(vec![]);
    }
    if uris.len() > 20 {
        return Err(DENY);
    }
    let work = work.ok_or(DENY)?;
    let owner: i32 = sqlx::query_scalar(
        "SELECT w.requester_user_id FROM public.work w
        JOIN public.agents a ON a.id=w.agent_id AND w.requester_user_id=a.user_id
        WHERE w.id=$1 AND w.agent_id=$2 AND w.deleted_at IS NULL AND a.deleted_at IS NULL
        FOR SHARE OF w,a",
    )
    .bind(work)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| STORAGE)?
    .ok_or(DENY)?;
    let per_file = limit(settings, "max_attachment_mb", 10, 25)?;
    let mut remaining = limit(settings, "max_total_attachment_mb", 20, 50)?;
    let mut result = Vec::new();
    for uri in uris {
        let (name, content) = Box::pin(crate::app::document::work_files::export_data(
            tx, agent, owner, work, uri,
        ))
        .await?;
        if content.len() > per_file {
            return Err(DENY);
        }
        remaining = remaining.checked_sub(content.len()).ok_or(DENY)?;
        result.push(Attachment { name, content });
    }
    Ok(result)
}
