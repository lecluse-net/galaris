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
    let owner = crate::app::work::lock_mail_work_owner(tx, work, agent)
        .await
        .map_err(|_| STORAGE)?
        .ok_or(DENY)?;
    let per_file = limit(settings, "max_attachment_mb", 10, 25)?;
    let mut remaining = limit(settings, "max_total_attachment_mb", 20, 50)?;
    let files = Box::pin(crate::app::document::work_files::export_data_batch(
        tx, agent, owner, work, uris,
    ))
    .await?;
    let mut result = Vec::with_capacity(files.len());
    for (name, content) in files {
        if content.len() > per_file {
            return Err(DENY);
        }
        remaining = remaining.checked_sub(content.len()).ok_or(DENY)?;
        result.push(Attachment { name, content });
    }
    Ok(result)
}
