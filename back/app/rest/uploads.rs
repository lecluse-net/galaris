//! Build the approved REST body from the same authorized, immutable file handles.
//! No transfer occurs while the locks are held. A resumed approval gets its own
//! handles and must match the original account, arguments and file identities.
use super::{Error, Prepared};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilePart {
    field: String,
    pub uri: String,
    filename: Option<String>,
    content_type: Option<String>,
}

pub struct Source {
    pub file: tokio::fs::File,
    pub name: String,
    pub media_type: String,
    pub size: u64,
    pub sha256: String,
}

pub struct Uploads {
    form: Option<Form>,
    raw: Option<(reqwest::Body, u64, String)>,
    entries: Vec<Value>,
}

fn body(file: tokio::fs::File, size: u64) -> reqwest::Body {
    let chunks = futures_util::stream::try_unfold(
        (file, size),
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

pub fn parse(request: &mut Value) -> Result<Option<(Uploads, Vec<FilePart>)>, Error> {
    let fields = request.as_object_mut().ok_or(Error::Rejected)?;
    let raw = fields.remove("file_uri").filter(|v| !v.is_null());
    let mut files: Vec<FilePart> = match fields.remove("files") {
        Some(value) => serde_json::from_value(value).map_err(|_| Error::Rejected)?,
        None => Vec::new(),
    };
    if raw.is_none() && files.is_empty() {
        return Ok(None);
    }
    if fields.contains_key("json_body") || fields.get("text_body").is_some_and(|v| !v.is_null()) {
        return Err(Error::Rejected);
    }
    let mut form = None;
    let values = fields.remove("form").filter(|v| !v.is_null());
    if let Some(uri) = raw {
        if !files.is_empty() || values.is_some() {
            return Err(Error::Rejected);
        }
        files.push(FilePart {
            field: String::new(),
            uri: uri.as_str().ok_or(Error::Rejected)?.into(),
            filename: None,
            content_type: None,
        });
    } else {
        let mut data = Form::new();
        if let Some(values) = values {
            for (name, value) in values.as_object().ok_or(Error::Rejected)? {
                let items = value
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(value));
                for item in items {
                    data = data.text(name.clone(), item.as_str().ok_or(Error::Rejected)?.to_owned());
                }
            }
        }
        form = Some(data);
    }
    Ok(Some((Uploads { form, raw: None, entries: Vec::new() }, files)))
}

impl Uploads {
    pub fn push(&mut self, part: FilePart, source: Source) -> Result<(), Error> {
        let filename = part.filename.unwrap_or_else(|| source.name.clone());
        let media = part
            .content_type
            .unwrap_or_else(|| source.media_type.clone());
        self.entries.push(json!([
            part.field,
            part.uri,
            filename,
            media,
            source.size,
            source.sha256
        ]));
        if let Some(data) = self.form.take() {
            if part.field.is_empty()
                || part.field.chars().any(char::is_control)
                || filename.is_empty()
                || filename.contains(['/', '\\'])
                || filename.chars().any(char::is_control)
            {
                return Err(Error::Rejected);
            }
            let size = source.size;
            let file = Part::stream_with_length(body(source.file, size), size)
                .file_name(filename)
                .mime_str(&media)
                .map_err(|_| Error::Rejected)?;
            self.form = Some(data.part(part.field, file));
        } else {
            self.raw = Some((body(source.file, source.size), source.size, media));
        }
        Ok(())
    }

    pub fn install(self, prepared: &mut Prepared) -> Result<Vec<Value>, Error> {
        prepared.install(self.raw, self.form)?;
        Ok(self.entries)
    }
}
