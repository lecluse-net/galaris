//! Private, browser-session scoped draft state for the native text composer.
//!
//! File drafts keep their storage owner. This slice never adopts or retires a
//! physical upload and never erases a draft different from the one submitted.

use galaris_database::{Error, PgRow, Postgres, Row, Transaction, query, query_scalar};
use galaris_conversation::standalone_round::attachment::document_png_uri;
use serde::{Deserialize, Serialize};
use serde_json::Value;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub user: i32,
    pub room: &'a str,
    pub family: &'a str,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Content {
    pub client_message_id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    files: Vec<Value>,
    #[serde(default)]
    resources: Vec<Value>,
    #[serde(default = "initial_effort")]
    effort: u8,
    pub topic_id: Option<String>,
    pub reply_to_message_id: Option<String>,
}

fn initial_effort() -> u8 { 2 }

impl Content {
    fn with_files_or_resources(&self) -> bool {
        !self.files.is_empty() || !self.resources.is_empty()
    }

    fn valid(&self) -> bool {
        self.text.chars().count() <= 100_000 && self.effort <= 5 && !self.text.contains('\0')
    }

    fn supported_assets(&self, attachments: bool) -> bool {
        self.files.is_empty() && (self.resources.is_empty() || (attachments
            && self.resources.len() == 1 && self.resources[0].as_object().is_some_and(|item| {
                item.len() == 2 && item.get("uri").and_then(Value::as_str).and_then(document_png_uri).is_some()
                    && item.get("name").and_then(Value::as_str)
                        .is_some_and(|name| name.chars().count() <= 1024 && !name.contains('\0'))
            })))
    }
}

#[derive(Serialize)]
pub struct Snapshot {
    revision: i32,
    content: Option<Content>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Write {
    pub expected_revision: i32,
    pub mutation_key: String,
    pub content: Option<Content>,
}

pub enum DraftFault {
    Invalid,
    Conflict,
    AssetsUnsupported,
}

pub enum Submitted {
    Saved,
    Local,
    Different,
}

fn content(row: &PgRow) -> Result<Option<Content>, Error> {
    let payload: &str = row.try_get("payload")?;
    if payload == "{}" {
        return Ok(None);
    }
    serde_json::from_str(payload).map(Some)
        .map_err(|_| Error::Protocol("Private Chat draft has an invalid payload".into()))
}

fn snapshot(row: Option<&PgRow>) -> Result<Snapshot, Error> {
    match row {
        Some(row) => Ok(Snapshot { revision: row.try_get("revision")?, content: content(row)? }),
        None => Ok(Snapshot { revision: 0, content: None }),
    }
}

async fn scoped(db: &mut Tx<'_>, scope: Scope<'_>) -> Result<Option<PgRow>, Error> {
    query(
        "SELECT id, revision, mutation_key::text, payload FROM public.chat_drafts
         WHERE user_id=$1 AND room_id=$2::text::uuid AND session_key=$3 FOR UPDATE",
    ).bind(scope.user).bind(scope.room).bind(scope.family).fetch_optional(&mut **db).await
}

async fn has_uploads(db: &mut Tx<'_>, scope: Scope<'_>) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS(SELECT FROM public.chat_draft_files
        WHERE user_id=$1 AND room_id=$2::text::uuid AND session_key=$3)",
    ).bind(scope.user).bind(scope.room).bind(scope.family).fetch_one(&mut **db).await
}

async fn claim(db: &mut Tx<'_>, scope: Scope<'_>) -> Result<Result<Option<PgRow>, DraftFault>, Error> {
    let row = scoped(db, scope).await?;
    if row.is_some() || scope.family.is_empty() {
        return Ok(Ok(row));
    }
    let legacy_scope = Scope { family: "", ..scope };
    if let Some(legacy) = scoped(db, legacy_scope).await? {
        if content(&legacy)?.is_some_and(|content| content.with_files_or_resources())
            || has_uploads(db, legacy_scope).await?
        {
            return Ok(Err(DraftFault::AssetsUnsupported));
        }
        query("UPDATE public.chat_drafts SET session_key=$2 WHERE id=$1")
            .bind(legacy.try_get::<i32, _>("id")?).bind(scope.family).execute(&mut **db).await?;
        return Ok(Ok(Some(legacy)));
    }
    if has_uploads(db, legacy_scope).await? {
        return Ok(Err(DraftFault::AssetsUnsupported));
    }
    // A concurrent request for this family may have claimed the legacy row.
    Ok(Ok(scoped(db, scope).await?))
}

pub async fn read(db: &mut Tx<'_>, scope: Scope<'_>) -> Result<Result<Snapshot, DraftFault>, Error> {
    match claim(db, scope).await? {
        Ok(row) => Ok(Ok(snapshot(row.as_ref())?)),
        Err(fault) => Ok(Err(fault)),
    }
}

pub async fn write(
    db: &mut Tx<'_>, scope: Scope<'_>, input: Write,
) -> Result<Result<Snapshot, DraftFault>, Error> {
    write_inner(db, scope, input, false).await
}

pub async fn write_with_attachments(
    db: &mut Tx<'_>, scope: Scope<'_>, input: Write,
) -> Result<Result<Snapshot, DraftFault>, Error> {
    write_inner(db, scope, input, true).await
}

async fn write_inner(
    db: &mut Tx<'_>, scope: Scope<'_>, input: Write, attachments: bool,
) -> Result<Result<Snapshot, DraftFault>, Error> {
    if input.expected_revision < 0 || input.content.as_ref().is_some_and(|content| !content.valid()) {
        return Ok(Err(DraftFault::Invalid));
    }
    if input.content.as_ref().is_some_and(|content| !content.supported_assets(attachments)) {
        return Ok(Err(DraftFault::AssetsUnsupported));
    }
    let row = match claim(db, scope).await? {
        Ok(row) => row,
        Err(fault) => return Ok(Err(fault)),
    };
    let row = if let Some(row) = row {
        row
    } else {
        query(
            "INSERT INTO public.chat_drafts(user_id,room_id,session_key,revision,payload)
             VALUES($1,$2::text::uuid,$3,0,'{}')
             ON CONFLICT ON CONSTRAINT uq_chat_draft_user_room_session DO NOTHING",
        ).bind(scope.user).bind(scope.room).bind(scope.family).execute(&mut **db).await?;
        scoped(db, scope).await?.ok_or_else(|| Error::Protocol("Chat draft disappeared".into()))?
    };
    if row.try_get::<Option<&str>, _>("mutation_key")? == Some(input.mutation_key.as_str()) {
        return Ok(Ok(snapshot(Some(&row))?));
    }
    let revision: i32 = row.try_get("revision")?;
    if revision != input.expected_revision || revision == i32::MAX {
        return Ok(Err(DraftFault::Conflict));
    }
    if content(&row)?.is_some_and(|content| !content.supported_assets(attachments)) || has_uploads(db, scope).await? {
        return Ok(Err(DraftFault::AssetsUnsupported));
    }
    let serialized = input.content.as_ref().map(serde_json::to_string).transpose()
        .map_err(|_| Error::Protocol("Could not encode the private Chat draft".into()))?
        .unwrap_or_else(|| "{}".to_owned());
    query("UPDATE public.chat_drafts SET revision=revision+1,mutation_key=$2::text::uuid,payload=$3 WHERE id=$1")
        .bind(row.try_get::<i32, _>("id")?).bind(input.mutation_key).bind(serialized).execute(&mut **db).await?;
    Ok(Ok(Snapshot { revision: revision + 1, content: input.content }))
}

/// Check the referenced saved draft, if any. An ahead-of-autosave local text
/// token remains valid with an explicitly empty file list, as in the browser.
pub async fn verify_submitted_text(
    db: &mut Tx<'_>, scope: Scope<'_>, revision: i32, client: &str,
    attachments: bool, resource_uris: &[String],
) -> Result<Result<Submitted, DraftFault>, Error> {
    let row = match claim(db, scope).await? {
        Ok(row) => row,
        Err(fault) => return Ok(Err(fault)),
    };
    let Some(row) = row else {
        return Ok(Ok(if revision == 0 { Submitted::Local } else { Submitted::Different }));
    };
    if row.try_get::<i32, _>("revision")? != revision {
        return Ok(Ok(Submitted::Different));
    }
    let Some(saved) = content(&row)? else {
        let local = revision == 0 && !has_uploads(db, scope).await?;
        return Ok(Ok(if local { Submitted::Local } else { Submitted::Different }));
    };
    if saved.client_message_id != client {
        return Ok(Ok(Submitted::Different));
    }
    if !saved.supported_assets(attachments) || has_uploads(db, scope).await? {
        return Ok(Err(DraftFault::AssetsUnsupported));
    }
    if !saved.resources.iter().map(|item| item["uri"].as_str().unwrap_or_default())
        .eq(resource_uris.iter().map(String::as_str))
    {
        return Ok(Ok(Submitted::Different));
    }
    Ok(Ok(Submitted::Saved))
}

/// Save and publication share the draft row lock. Compare again even though the
/// submitter checked this identity, so mutation must retain this exact fence.
pub async fn clear_sent_text(
    db: &mut Tx<'_>, scope: Scope<'_>, revision: i32, client: &str,
) -> Result<(), Error> {
    if revision == i32::MAX {
        return Ok(());
    }
    query(
        "UPDATE public.chat_drafts SET payload='{}',last_sent_key=$5::text::uuid,
                revision=revision+1,mutation_key=NULL
         WHERE user_id=$1 AND room_id=$2::text::uuid AND session_key=$3 AND revision=$4
           AND payload::jsonb->>'client_message_id'=$5",
    ).bind(scope.user).bind(scope.room).bind(scope.family).bind(revision).bind(client).execute(&mut **db).await?;
    Ok(())
}

/// A local revision-zero submission can beat its own autosave. Advance the
/// private cursor only when there is still no saved text for this session.
pub async fn acknowledge_local_text(db: &mut Tx<'_>, scope: Scope<'_>, client: &str) -> Result<(), Error> {
    query(
        "INSERT INTO public.chat_drafts AS existing_draft(user_id,room_id,session_key,revision,payload,last_sent_key)
         VALUES($1,$2::text::uuid,$3,1,'{}',$4::text::uuid)
         ON CONFLICT ON CONSTRAINT uq_chat_draft_user_room_session
         DO UPDATE SET revision=1,last_sent_key=excluded.last_sent_key,mutation_key=NULL
         WHERE existing_draft.revision=0 AND existing_draft.payload='{}'",
    ).bind(scope.user).bind(scope.room).bind(scope.family).bind(client).execute(&mut **db).await?;
    Ok(())
}
