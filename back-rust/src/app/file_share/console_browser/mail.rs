//! Read-only File Share projection of a live Mail account. The human browser
//! never admits a receipt for autonomous processing or authorizes a mutation.
use super::{Actor, ApiError, AppState, HeaderMap, Json, Response, StatusCode, Value, json, uri};
use crate::{
    app::connection::runtime,
    bridge::mail::{
        browser::{Account, Folder, label},
        indexed,
    },
    core::authorize,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tokio::time::{Duration, timeout};

mod listing;
type Result<T> = std::result::Result<T, ApiError>;

fn missing() -> ApiError {
    super::unavailable(&HeaderMap::new())
}
fn invalid() -> ApiError {
    super::invalid(&HeaderMap::new())
}

#[derive(PartialEq)]
struct Browser {
    code: String,
    prefix: String,
    path: String,
    connection: Option<i32>,
    account: Option<Account>,
    labels: Vec<(i32, String)>,
    indexed: Option<Value>,
}

impl Browser {
    async fn bind(
        state: &AppState,
        actor: &Actor,
        agent: i32,
        uri: &str,
        rights: super::MetadataAccess,
    ) -> Result<(Self, Option<indexed::Probe>)> {
        let (code, locator) = uri.split_once("://").ok_or_else(invalid)?;
        if locator.contains(['?', '#', '\\']) || locator.split('/').any(|p| matches!(p, "." | ".."))
        {
            return Err(invalid());
        }
        let headers = HeaderMap::new();
        let mut tx = state.pool.begin().await?;
        actor
            .lock_grant(&mut tx, &headers, &["MAIL_ACCESS", "MAIL_EDIT"])
            .await?;
        if code != "mail"
            && !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, rights.grants()).await?
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "File privilege required",
            ));
        }
        let global =
            authorize::lock_any(&mut tx, actor.user.id, actor.role_id, super::GLOBAL).await?;
        let (service, mixed): (i32, bool) = sqlx::query_as(
            "SELECT id, coalesce(file_share_config->>'service' <> 'mail', false)
             FROM public.services WHERE code=$1 AND jsonb_typeof(mail_config)='object'
               AND EXISTS(SELECT FROM public.agents WHERE id=$2 AND deleted_at IS NULL
                   AND ($3 OR user_id=$4))",
        )
        .bind(code)
        .bind(agent)
        .bind(global)
        .bind(actor.user.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(missing)?;
        let base = if mixed { "mail/" } else { "" };
        let locator = locator.strip_prefix(base).ok_or_else(missing)?;
        let ids:Vec<i32>=sqlx::query_scalar(
            "SELECT id FROM public.connections WHERE service_id=$1 AND agent_id=$2 AND active ORDER BY id",
        ).bind(service).bind(agent).fetch_all(&mut *tx).await?;
        let (connection, path, prefix) = if let Some(rest) = locator.strip_prefix("account/") {
            let (id, path) = rest.split_once('/').ok_or_else(invalid)?;
            let n = id.parse::<i32>().map_err(|_| invalid())?;
            if !ids.contains(&n) || n.to_string() != id {
                return Err(missing());
            }
            (Some(n), path, format!("{base}account/{n}/"))
        } else if ids.len() == 1 {
            (Some(ids[0]), locator, base.into())
        } else if ids.len() > 1 && locator.is_empty() {
            (None, "", base.into())
        } else {
            return Err(missing());
        };
        let mut browser = Self {
            code: code.to_owned(),
            prefix: format!("{code}://{prefix}"),
            path: path.to_owned(),
            connection,
            account: None,
            labels: Vec::new(),
            indexed: None,
        };
        let mut probe = None;
        let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        if let Some(id) = connection {
            let saved = runtime::managed_mail_account(&mut tx, id, actor, global, &headers)
                .await?
                .filter(|a| a.agent_id == agent && a.service_id == service && a.active)
                .ok_or_else(missing)?;
            let account = Account::from_saved(&saved, key).ok_or_else(invalid)?;
            if let Some(approver) = account.approver
                && !sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM public.users WHERE id=$1 AND is_active)",
                )
                .bind(approver)
                .fetch_one(&mut *tx)
                .await?
            {
                return Err(invalid());
            }
            browser.account = Some(account);
            if path.starts_with("indexed/") {
                let normalized = format!("{code}://account/{id}/{path}");
                probe = Some(
                    indexed::prepare(&mut tx, agent, id, &normalized, key)
                        .await?
                        .ok_or_else(missing)?,
                );
                browser.indexed=Some(sqlx::query_scalar(
                    "SELECT r.content FROM public.mail_inbound_receipts r
                     JOIN public.connections c ON r.connection_id=c.id AND c.agent_id=r.agent_id
                     LEFT JOIN public.connection_function_state l ON l.connection_id=c.id
                        AND l.capability_kind='tool' AND l.function_name='mail_process'
                     LEFT JOIN public.service_function_state g ON g.service_id=c.service_id
                        AND g.capability_kind='tool' AND g.function_name='mail_process'
                     WHERE c.id=$1 AND r.message_ref=split_part($2,'/',2)
                       AND r.authorization_generation::text=split_part($2,'/',3)
                       AND r.authorized_at IS NOT NULL AND r.status NOT IN ('blocked','rejected')
                       AND coalesce(l.state, CASE l.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,
                           g.state, CASE g.enabled WHEN true THEN 'enabled' WHEN false THEN 'disabled' END,'ask') <> 'disabled'
                     FOR SHARE OF r"
                ).bind(id).bind(path).fetch_optional(&mut *tx).await?.ok_or_else(missing)?);
            }
        } else {
            // Resolve labels from the non-secret email parameter only.
            let rows: Vec<(i32,String)>=sqlx::query_as(
                "SELECT c.id,coalesce(CASE WHEN s.connection_schema->'params'->p.key->>'type'='string' THEN
                     CASE WHEN s.global_params->p.key->>'forced'='true' THEN s.global_params->p.key->>'value'
                     ELSE coalesce(nullif(v.param_value,''),s.global_params->p.key->>'value') END END,s.label)
                 FROM public.connections c JOIN public.services s ON s.id=c.service_id
                 CROSS JOIN LATERAL (SELECT coalesce(s.mail_config#>>'{param_map,email_address}','email_address') AS key) p
                 LEFT JOIN public.connection_params v ON v.connection_id=c.id AND v.param_name=p.key
                 WHERE c.agent_id=$1 AND c.service_id=$2 AND c.active ORDER BY c.id",
            ).bind(agent).bind(service).fetch_all(&mut *tx).await?;
            browser.labels = rows;
        }
        tx.commit().await?;
        Ok((browser, probe))
    }

    fn mailbox(&self) -> Result<&Account> {
        self.account.as_ref().ok_or_else(missing)
    }

    fn entry(&self, path: &str, name: &str, dir: bool, media: &str, size: Option<u64>) -> Value {
        let mut metadata = json!({"service_code":self.code});
        if let Some(id) = self.connection {
            metadata["mail_connection_id"] = json!(id);
        }
        json!({"uri":format!("{}{path}",self.prefix),"name":name,"entry_name":name,
          "media_type":media,"size":size,"is_collection":dir,"indexing_status":"excluded",
          "checksum":null,"etag":null,"revision":null,"modified_at":null,"lock_version":null,
          "metadata":metadata,"capabilities":if dir{json!(["info","list"])}else{json!(["copy","info","read"])}})
    }

    fn summary(&self, folder: &str, summary: &Value) -> Result<Value> {
        let reference = summary["ref"].as_str().ok_or_else(missing)?;
        let raw = URL_SAFE_NO_PAD
            .decode(reference.strip_prefix("m1_").ok_or_else(missing)?)
            .map_err(|_| missing())?;
        let decoded: Value = serde_json::from_slice(&raw).map_err(|_| missing())?;
        let uid = decoded["uid"]
            .as_i64()
            .filter(|n| *n > 0)
            .ok_or_else(missing)?;
        let title = summary["subject"]
            .as_str()
            .unwrap_or("")
            .replace(|c: char| c.is_control() || matches!(c, '/' | '\\'), "_");
        let title = title.trim().chars().take(180).collect::<String>();
        let name = if title.is_empty() { "message" } else { &title };
        let mut row = self.entry(
            &format!("{folder}message-{reference}.eml"),
            &format!("{name}.eml"),
            false,
            "message/rfc822",
            None,
        );
        row["modified_at"] = summary["date"].clone();
        row["metadata"]["sort_order"] = json!(-uid);
        row["metadata"]["mail_message_ref"] = json!(reference);
        for key in [
            "subject",
            "from_name",
            "from_address",
            "seen",
            "flagged",
            "has_attachments",
        ] {
            row["metadata"][key] = summary[key].clone();
        }
        Ok(row)
    }

    async fn file(&self, probe: Option<indexed::Probe>, load: bool) -> Result<(Value, Vec<u8>)> {
        let path = &self.path;
        if let Some(message) = &self.indexed {
            let probe = probe.ok_or_else(missing)?;
            let part = path.rsplit('/').next().ok_or_else(invalid)?;
            let (mut row, bytes) = if part == "body.txt" {
                if !probe.readable().await {
                    return Err(missing());
                }
                let bytes = message["body"]
                    .as_str()
                    .unwrap_or("")
                    .replace('\0', "")
                    .into_bytes();
                let name = message["subject"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Mail");
                let mut row = self.entry(
                    path,
                    name,
                    false,
                    "text/vnd.galaris.mail",
                    Some(bytes.len() as u64),
                );
                row["checksum"] = json!(hex::encode(Sha256::digest(&bytes)));
                (row, bytes)
            } else {
                let item = message["attachments"]
                    .as_array()
                    .and_then(|list| list.iter().find(|p| p["part_id"] == part))
                    .ok_or_else(missing)?;
                let media = item["media_type"]
                    .as_str()
                    .filter(|m| *m != "text/vnd.galaris.mail")
                    .unwrap_or("text/plain");
                let size = item["size"].as_u64().ok_or_else(missing)?;
                let bytes = if load {
                    probe
                        .attachment(part, size as usize)
                        .await
                        .filter(|b| b.len() as u64 == size)
                        .ok_or_else(missing)?
                } else {
                    if !probe.readable().await {
                        return Err(missing());
                    }
                    Vec::new()
                };
                (
                    self.entry(
                        path,
                        item["filename"].as_str().ok_or_else(missing)?,
                        false,
                        media,
                        Some(size),
                    ),
                    bytes,
                )
            };
            row["modified_at"] = message["date"].clone();
            return Ok((row, bytes));
        }
        let account = self.mailbox()?;
        if let Some(locator) = path.strip_prefix("attachment/") {
            let (reference, rest) = locator.split_once('/').ok_or_else(invalid)?;
            let (part, filename) = rest.split_once('/').ok_or_else(invalid)?;
            let name = uri::relative_path(filename)
                .filter(|s| s != "." && !s.contains('/'))
                .ok_or_else(invalid)?;
            if !part
                .strip_prefix("part-")
                .is_some_and(|s| s.parse::<usize>().is_ok_and(|n| n > 0))
            {
                return Err(invalid());
            }
            let mime = mime_guess::from_path(&name)
                .first_raw()
                .unwrap_or("application/octet-stream");
            let bytes = if load {
                account.bytes(reference, Some(part)).await?
            } else {
                Vec::new()
            };
            return Ok((self.entry(path, &name, false, mime, None), bytes));
        }
        let (parent, filename) = path.rsplit_once('/').ok_or_else(invalid)?;
        let reference = filename
            .strip_prefix("message-")
            .and_then(|s| s.strip_suffix(".eml"))
            .ok_or_else(invalid)?;
        let parent = format!("{parent}/");
        let tree = listing::tree(account.folders().await?)?;
        let mailbox = tree
            .get(&parent)
            .and_then(|f| f.selectable())
            .ok_or_else(missing)?;
        let summary = account.header(mailbox, reference).await?;
        let bytes = if load {
            account.bytes(reference, None).await?
        } else {
            Vec::new()
        };
        Ok((self.summary(&parent, &summary)?, bytes))
    }
}

enum Read<'a> {
    Info,
    Page(usize, Option<&'a str>),
    Content,
    Search,
}

async fn read(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    read: Read<'_>,
    rights: super::MetadataAccess,
) -> Result<(Value, Vec<u8>)> {
    timeout(Duration::from_secs(120), async {
        let (browser, probe) = Browser::bind(state, actor, agent, uri, rights).await?;
        let result = match read {
            Read::Info if browser.path.is_empty() || browser.path.ends_with('/') => {
                (browser.directory().await?, Vec::new())
            }
            Read::Info | Read::Content => {
                browser.file(probe, matches!(read, Read::Content)).await?
            }
            Read::Page(limit, cursor) => (browser.list(limit, cursor).await?, Vec::new()),
            // The browser requests recursive traversal. Mail accepts only a
            // single IMAP folder at a time and never advertises search.
            Read::Search => return Err(invalid()),
        };
        if Browser::bind(state, actor, agent, uri, rights).await?.0 != browser {
            return Err(missing());
        }
        Ok(result)
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Mail provider timed out"))?
}

pub(super) async fn info(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    _management: bool,
    rights: super::MetadataAccess,
) -> Result<Json<Value>> {
    Ok(Json(read(state, actor, agent, uri, Read::Info, rights).await?.0))
}
pub(super) async fn entries(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    _management: bool,
    limit: usize,
    cursor: Option<&str>,
) -> Result<Json<Value>> {
    Ok(Json(
        read(state, actor, agent, uri, Read::Page(limit, cursor), super::MetadataAccess::Browser)
            .await?
            .0,
    ))
}
pub(super) async fn search(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    _management: bool,
    _query: &str,
    _cursor: Option<&str>,
) -> Result<Json<Value>> {
    Ok(Json(read(state, actor, agent, uri, Read::Search, super::MetadataAccess::Browser).await?.0))
}
// Keep the allowance until the HTTP body or its final byte range is dropped.
// IMAP admission alone would not bound simultaneous slow clients.
static DOWNLOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
struct Payload {
    bytes: Vec<u8>,
    _permit: tokio::sync::SemaphorePermit<'static>,
}

impl AsRef<[u8]> for Payload {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

pub(super) async fn content(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    _management: bool,
    preview: bool,
    headers: &HeaderMap,
) -> Result<Response> {
    let permit = DOWNLOADS
        .try_acquire()
        .map_err(|_| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Busy"))?;
    let (entry, bytes) = read(state, actor, agent, uri, Read::Content, super::MetadataAccess::Browser).await?;
    let size = bytes.len() as u64;
    let (media, disposition) = super::content::presentation(
        entry["media_type"]
            .as_str()
            .unwrap_or("application/octet-stream"),
        preview,
    );
    let name = entry["name"].as_str().ok_or_else(invalid)?;
    let mut reply = Response::builder()
        .header("Content-Type", media)
        .header(
            "Content-Disposition",
            format!("{disposition}; filename*=UTF-8''{}", uri::encode(name, b"")),
        )
        .header("Cache-Control", "private, no-store")
        .header("Accept-Ranges", "bytes")
        .header("Content-Security-Policy", "sandbox; default-src 'none'")
        .header("X-Content-Type-Options", "nosniff");
    let mut bytes = axum::body::Bytes::from_owner(Payload {
        bytes,
        _permit: permit,
    });
    if headers.get_all("range").iter().count() > 1 {
        return super::content::unsatisfiable(size);
    }
    if let Some(range) = headers.get("range") {
        let Some((start, len)) = range
            .to_str()
            .ok()
            .and_then(|s| super::content::parse_range(s, size))
        else {
            return super::content::unsatisfiable(size);
        };
        reply = reply.status(StatusCode::PARTIAL_CONTENT).header(
            "Content-Range",
            format!("bytes {start}-{}/{size}", start + len - 1),
        );
        bytes = bytes.slice(start as usize..(start + len) as usize);
    }
    reply
        .header("Content-Length", bytes.len())
        .body(axum::body::Body::from(bytes))
        .map_err(|_| ApiError::internal())
}
