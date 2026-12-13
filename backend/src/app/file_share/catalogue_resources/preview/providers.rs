use super::*;
use crate::app::messenger;
use sqlx::{Postgres, Transaction};
use std::os::unix::fs::OpenOptionsExt;
use tokio::io::AsyncWriteExt;

// Unlinked from allocation, so a client cancellation, timeout or codec
// failure does not accumulate files or leave a pathname to reopen.
fn temporary() -> Result<std::fs::File, ApiError> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_TMPFILE)
        .open(std::env::temp_dir())
        .map_err(|_| unavailable())
}

async fn stream(mut response: reqwest::Response, limit: u64) -> Result<File, ApiError> {
    if response.content_length().is_some_and(|size| size > limit) {
        return Err(unavailable());
    }
    let mut output = File::from_std(temporary()?);
    let mut size = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        size += chunk.len() as u64;
        if size > limit {
            return Err(unavailable());
        }
        output.write_all(&chunk).await.map_err(|_| unavailable())?;
    }
    output.flush().await.map_err(|_| unavailable())?;
    Ok(output)
}

type Source = (String, Value, Option<File>);

pub(super) async fn source(
    request: &Request<'_>,
    mut db: Transaction<'static, Postgres>,
    l: &Location,
    download: bool,
    limit: u64,
) -> Result<Source, ApiError> {
    let (scheme, path) = l.uri.split_once("://").ok_or_else(unavailable)?;
    if l.mail_stamp.is_some() {
        return mail(request, db, l, download, limit).await;
    }
    if l.journal {
        return attachment(request, db, l, download, limit).await;
    }
    let decoded = file_share::console_browser::uri::relative_path(path).ok_or_else(unavailable)?;
    if decoded == "." || path.ends_with('/') {
        return Err(unavailable());
    }
    let name = decoded
        .rsplit('/')
        .next()
        .ok_or_else(unavailable)?
        .to_owned();
    let encryption = request.state.encryption.as_deref();
    if scheme == "console" {
        let (id, account, _) =
            ConsoleFiles::open_for_agent(&mut db, request.agent, encryption, false)
                .await?
                .ok_or_else(unavailable)?;
        if id != l.connection_id {
            return Err(unavailable());
        }
        db.commit().await?;
        let info = account
            .file_info(decoded.clone(), false, 0)
            .await
            .map_err(|_| unavailable())?;
        if info.is_dir || info.size > limit {
            return Err(unavailable());
        }
        let source = if download {
            let (source, size) = account
                .download_to(decoded, temporary()?, 0, None, limit, true)
                .await
                .map_err(|_| unavailable())?;
            if size != info.size {
                return Err(unavailable());
            }
            Some(File::from_std(source))
        } else {
            None
        };
        let modified = (!info.modified_at.is_empty()).then_some(info.modified_at);
        return Ok((
            name,
            json!({"size":info.size,"modified_at":modified,"media_type":info.mime_type,"is_collection":false}),
            source,
        ));
    }
    let sql = format!(
        "SELECT EXISTS(SELECT FROM (SELECT $2::text AS uri,$3::text AS scheme) source
        CROSS JOIN LATERAL ({}) binding WHERE binding.connection_id=$4 AND binding.stamp=$5)",
        include_str!("../../connected_binding.sql").replace("/* metadata only */", ",'affine'")
    );
    if !sqlx::query_scalar::<_, bool>(&sql)
        .bind(request.agent)
        .bind(&l.uri)
        .bind(scheme)
        .bind(l.connection_id)
        .bind(&l.binding_stamp)
        .fetch_one(&mut *db)
        .await?
    {
        return Err(unavailable());
    }
    let transport = connected::account(&mut db, request.agent, l.connection_id, scheme, encryption)
        .await?
        .ok_or_else(unavailable)?;
    db.commit().await?;
    use connected::Transport;
    let entry = match &transport {
        Transport::Affine(account) => {
            let response = account.open(path).await.ok_or_else(unavailable)?;
            let media = response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .unwrap_or("application/octet-stream")
                .trim();
            let info =
                json!({"size":response.content_length(),"media_type":media,"is_collection":false});
            let source = if download {
                Some(stream(response, limit).await?)
            } else {
                None
            };
            return Ok((name, info, source));
        }
        Transport::Nextcloud(account) => account.browse(path, false).await,
        Transport::Samba(account) => account.browse(path, false).await,
    }
    .map_err(|_| unavailable())?
    .pop()
    .ok_or_else(unavailable)?;
    if entry.directory || entry.size > limit {
        return Err(unavailable());
    }
    let source = if download {
        Some(match transport {
            Transport::Nextcloud(account) => {
                stream(account.open(path).await.ok_or_else(unavailable)?, limit).await?
            }
            Transport::Samba(account) => {
                let mut file = File::from_std(temporary()?);
                let mut offset = 0;
                while offset < entry.size {
                    let chunk = (entry.size - offset).min(8 * 1024 * 1024);
                    let data = account
                        .read(path, offset, chunk)
                        .await
                        .map_err(|_| unavailable())?;
                    if data.len() as u64 != chunk {
                        return Err(unavailable());
                    }
                    file.write_all(&data).await.map_err(|_| unavailable())?;
                    offset += chunk;
                }
                file.flush().await.map_err(|_| unavailable())?;
                file
            }
            Transport::Affine(_) => return Err(unavailable()),
        })
    } else {
        None
    };
    Ok((
        name,
        json!({"size":entry.size,"modified_at":entry.modified,"media_type":entry.mime,"etag":entry.etag,"is_collection":false}),
        source,
    ))
}

async fn attachment(
    request: &Request<'_>,
    mut db: Transaction<'static, Postgres>,
    l: &Location,
    download: bool,
    limit: u64,
) -> Result<Source, ApiError> {
    let chat = l.uri.starts_with("chat://");
    let id = if chat {
        let sql = format!(
            "WITH requested AS MATERIALIZED (SELECT $2::text AS uri) SELECT p.file_id FROM requested source CROSS JOIN LATERAL ({}) p",
            messenger::agent_chat_attachment_sql()
        );
        sqlx::query_scalar::<_, Uuid>(&sql)
            .bind(request.agent)
            .bind(&l.uri)
            .fetch_optional(&mut *db)
            .await?
            .ok_or_else(unavailable)?
    } else {
        let protocol = l.protocol.as_deref().ok_or_else(unavailable)?;
        let mut verified = vec![];
        if matches!(protocol, "telegram" | "whatsapp") {
            db.commit().await?;
            verified.push(
                messenger::verify_archive(
                    request.state,
                    request.agent,
                    l.connection_id,
                    l.service_id,
                    protocol,
                )
                .await
                .ok_or_else(unavailable)?,
            );
            let (next, current) = request.locate().await?;
            if current != *l {
                return Err(unavailable());
            }
            db = next;
        }
        let accounts = messenger::archived_accounts(
            &mut db,
            request.agent,
            request.state.encryption.as_deref(),
            &verified,
        )
        .await?;
        let check =
            messenger::with_archive_accounts(&messenger::catalogue_attachment_sql(), "$4::jsonb");
        let sql=format!("SELECT ({check}) FROM (SELECT $2::text AS uri) entry
            CROSS JOIN (SELECT split_part($2,'://',1) AS service_code,$3::integer AS connection_id) binding");
        if !sqlx::query_scalar::<_, bool>(&sql)
            .bind(request.agent)
            .bind(&l.uri)
            .bind(l.connection_id)
            .bind(json!(accounts))
            .fetch_one(&mut *db)
            .await?
        {
            return Err(unavailable());
        }
        Uuid::parse_str(l.uri.rsplit('/').next().ok_or_else(unavailable)?)
            .map_err(|_| unavailable())?
    };
    let (name,mime,size):(String,String,Option<i64>)=sqlx::query_as(
        "SELECT coalesce(f.name,m.name),coalesce(nullif(m.mime_type,''),'application/octet-stream'),m.size_bytes::bigint
         FROM public.messenger_files m LEFT JOIN public.files f ON f.id=m.id AND f.deleted_at IS NULL
         WHERE m.id=$1 AND m.connection_id=$2 AND m.deleted_at IS NULL")
        .bind(id).bind(l.connection_id).fetch_optional(&mut *db).await?.ok_or_else(unavailable)?;
    if size.is_some_and(|n| n < 0 || n as u64 > limit) {
        return Err(unavailable());
    }
    let source = if download && chat {
        let file = downloads::open(
            &mut db,
            &crate::core::storage::configured_file_root().ok_or_else(unavailable)?,
            request.agent,
            id,
        )
        .await?;
        db.commit().await?;
        Some(file.file)
    } else {
        db.commit().await?;
        if download {
            Some(
                messenger::download_archive(
                    request.state,
                    request.agent,
                    l.connection_id,
                    &l.uri,
                    limit,
                )
                .await?
                .ok_or_else(unavailable)?,
            )
        } else {
            None
        }
    };
    Ok((
        name,
        json!({"size":size,"media_type":mime,"is_collection":false}),
        source,
    ))
}

async fn mail(
    request: &Request<'_>,
    mut db: Transaction<'static, Postgres>,
    l: &Location,
    download: bool,
    limit: u64,
) -> Result<Source, ApiError> {
    let uri = l.uri.replacen("://mail/account/", "://account/", 1);
    let probe = crate::bridge::mail::indexed::prepare(
        &mut db,
        request.agent,
        l.connection_id,
        &uri,
        request
            .state
            .encryption
            .as_deref()
            .ok_or_else(unavailable)?,
    )
    .await?
    .ok_or_else(unavailable)?;
    let content=sqlx::query_scalar::<_,Value>(
        "SELECT content FROM public.mail_inbound_receipts
         WHERE agent_id=$1 AND connection_id=$2 AND message_ref=split_part($3,'/',6)
           AND authorization_generation::text=split_part($3,'/',7) AND authorized_at IS NOT NULL AND content IS NOT NULL")
        .bind(request.agent).bind(l.connection_id).bind(&uri).fetch_optional(&mut *db).await?.ok_or_else(unavailable)?;
    db.commit().await?;
    let part = uri.rsplit('/').next().ok_or_else(unavailable)?;
    let (name, metadata, body) = mail_descriptor(&content, part).ok_or_else(unavailable)?;
    if metadata["size"].as_u64().is_some_and(|size| size > limit) {
        return Err(unavailable());
    }
    let payload = if download && body.is_none() {
        Some(
            probe
                .attachment(part, limit as usize)
                .await
                .ok_or_else(unavailable)?,
        )
    } else {
        if !probe.readable().await {
            return Err(unavailable());
        }
        if download { body } else { None }
    };
    let file = if let Some(bytes) = payload {
        if bytes.len() as u64 > limit {
            return Err(unavailable());
        }
        Some(
            tokio::task::spawn_blocking(move || {
                crate::core::storage::sealed_file(&bytes).map(File::from_std)
            })
            .await
            .map_err(|_| ApiError::internal())?
            .map_err(|_| unavailable())?,
        )
    } else {
        None
    };
    Ok((name, metadata, file))
}

fn mail_descriptor(content: &Value, part: &str) -> Option<(String, Value, Option<Vec<u8>>)> {
    let modified = content["date"].as_str().map(|date| {
        chrono::DateTime::parse_from_rfc3339(date)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false))
            .unwrap_or_else(|_| date.to_string())
    });
    if part == "body.txt" {
        let bytes = content["body"]
            .as_str()
            .unwrap_or("")
            .replace('\0', "")
            .into_bytes();
        let name = content["subject"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Mail");
        return Some((
            name.into(),
            json!({"size":bytes.len(),"media_type":"text/vnd.galaris.mail","is_collection":false,
            "modified_at":modified,"checksum":hex::encode(Sha256::digest(&bytes))}),
            Some(bytes),
        ));
    }
    let attachment = content["attachments"]
        .as_array()?
        .iter()
        .find(|a| a["part_id"] == part)?;
    let mime = match attachment["media_type"]
        .as_str()
        .unwrap_or("application/octet-stream")
    {
        "text/vnd.galaris.mail" => "text/plain",
        value => value,
    };
    Some((
        attachment["filename"].as_str()?.into(),
        json!({"size":attachment["size"].as_u64()?,"media_type":mime,
        "is_collection":false,"modified_at":modified}),
        None,
    ))
}

#[test]
fn indexed_mail_requires_the_requested_part_and_preserves_its_content_type() {
    let message = json!({"subject":"Synthetic","body":"Hi","date":"2026-01-02T03:04:05Z",
        "attachments":[{"filename":"example.txt","part_id":"2","size":12,"media_type":"text/vnd.galaris.mail"}]});
    let (_, info, payload) = mail_descriptor(&message, "body.txt").unwrap();
    assert_eq!(info["modified_at"], "2026-01-02T03:04:05+00:00");
    assert_eq!(info["checksum"], hex::encode(Sha256::digest(b"Hi")));
    assert_eq!(payload.unwrap(), b"Hi");
    let (name, info, payload) = mail_descriptor(&message, "2").unwrap();
    assert_eq!(name, "example.txt");
    assert_eq!(info["media_type"], "text/plain");
    assert!(payload.is_none());
    assert!(mail_descriptor(&message, "3").is_none());
}
