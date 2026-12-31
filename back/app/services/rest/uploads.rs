//! Build the approved REST body from the same authorized, immutable file handles.
//! No transfer occurs while the locks are held. A resumed approval gets its own
//! handles and must match the original account, arguments and file identities.
use super::{Error, Prepared};
use crate::app::{
    file_share::{self, ManagedDownload},
    inference::contracts::InferenceError,
    services::native_capabilities as native,
};
use reqwest::{
    RequestBuilder,
    header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderValue},
    multipart::{Form, Part},
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use tokio::io::AsyncReadExt;

const INVALID: InferenceError =
    InferenceError::InvalidRequest("Choose a single REST body and supply readable file URIs.");

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePart {
    field: String,
    uri: String,
    filename: Option<String>,
    content_type: Option<String>,
}

pub(in crate::app::services) struct Uploads {
    form: Option<Form>,
    raw: Option<(ManagedDownload, String)>,
    pub(in crate::app::services) identity: Value,
}

fn body(source: ManagedDownload) -> reqwest::Body {
    let chunks = futures_util::stream::try_unfold(
        (source.file, source.size),
        |(mut file, remaining)| async move {
            if remaining == 0 {
                return Ok::<_, std::io::Error>(None);
            }
            let mut chunk = vec![0; remaining.min(64 * 1024) as usize];
            file.read_exact(&mut chunk).await?;
            let left = remaining - chunk.len() as u64;
            Ok(Some((chunk, (file, left))))
        },
    );
    reqwest::Body::wrap_stream(chunks)
}

pub(in crate::app::services) async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    manager: i32,
    request: &mut Value,
) -> Result<Option<Uploads>, InferenceError> {
    let fields = request.as_object_mut().ok_or(INVALID)?;
    let raw = fields.remove("file_uri").filter(|v| !v.is_null());
    let mut files: Vec<FilePart> = match fields.remove("files") {
        Some(value) => serde_json::from_value(value).map_err(|_| INVALID)?,
        None => Vec::new(),
    };
    if raw.is_none() && files.is_empty() {
        return Ok(None);
    }
    if fields.contains_key("json_body") || fields.get("text_body").is_some_and(|v| !v.is_null()) {
        return Err(INVALID);
    }
    let mut form = None;
    let values = fields.remove("form").filter(|v| !v.is_null());
    if let Some(uri) = raw {
        if !files.is_empty() || values.is_some() {
            return Err(INVALID);
        }
        files.push(FilePart {
            field: String::new(),
            uri: uri.as_str().ok_or(INVALID)?.into(),
            filename: None,
            content_type: None,
        });
    } else {
        let mut data = Form::new();
        if let Some(values) = values {
            for (name, value) in values.as_object().ok_or(INVALID)? {
                let items = value
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(value));
                for item in items {
                    data = data.text(name.clone(), item.as_str().ok_or(INVALID)?.to_owned());
                }
            }
        }
        form = Some(data);
    }
    let access = native::documentation_accounts(tx, agent, "file_read").await?;
    let mut entries = Vec::new();
    let mut raw = None;
    for part in files {
        let source = file_share::open_export(tx, agent, manager, &part.uri).await?;
        let filename = part.filename.unwrap_or_else(|| source.name.clone());
        let media = part
            .content_type
            .unwrap_or_else(|| source.media_type.clone());
        entries.push(json!([
            part.field,
            part.uri,
            filename,
            media,
            source.size,
            source.sha256
        ]));
        if let Some(data) = form.take() {
            if part.field.is_empty()
                || part.field.chars().any(char::is_control)
                || filename.is_empty()
                || filename.contains(['/', '\\'])
                || filename.chars().any(char::is_control)
            {
                return Err(INVALID);
            }
            let size = source.size;
            let file = Part::stream_with_length(body(source), size)
                .file_name(filename)
                .mime_str(&media)
                .map_err(|_| INVALID)?;
            form = Some(data.part(part.field, file));
        } else {
            raw = Some((source, media));
        }
    }
    Ok(Some(Uploads {
        form,
        raw,
        identity: json!([access.primary, entries]),
    }))
}

impl Uploads {
    pub(in crate::app::services) fn install(self, prepared: &mut Prepared) -> Result<(), Error> {
        let request = &mut prepared.request;
        if let Some((source, media)) = self.raw {
            if !request.headers().contains_key(CONTENT_TYPE) {
                let value = HeaderValue::from_str(&media).map_err(|_| Error::Rejected)?;
                request.headers_mut().insert(CONTENT_TYPE, value);
            }
            request
                .headers_mut()
                .insert(CONTENT_LENGTH, HeaderValue::from(source.size));
            *request.body_mut() = Some(body(source));
        } else if let Some(data) = self.form {
            // The boundary must be the one generated by the multipart encoder.
            request.headers_mut().remove(CONTENT_TYPE);
            let empty = reqwest::Request::new(request.method().clone(), request.url().clone());
            let request = std::mem::replace(request, empty);
            prepared.request = RequestBuilder::from_parts(prepared.client.clone(), request)
                .multipart(data)
                .build()
                .map_err(|_| Error::Rejected)?;
        }
        Ok(())
    }
}
