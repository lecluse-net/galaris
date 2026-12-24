//! A reviewed change binds the live account and both locators. The transport
//! receives only validated names and the version returned by the file service.
use super::*;
use crate::app::file_share::{
    console_browser::uri, media_console::MediaBinding, observations::Observation,
};
use crate::bridge::file_locator::Entry;
use base64::{Engine, engine::general_purpose::STANDARD};
use caps::FileChange as Op;

pub(crate) fn connected_change(args: &Value) -> bool {
    args["expected_etag"].is_string()
}

pub(crate) fn connected_creation(args: &Value) -> bool {
    connected_path(args.get("path"))
}

pub(crate) fn connected_path(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .and_then(|path| path.split_once("://"))
        .is_some_and(|(scheme, path)| {
            archive_read::service_scheme(scheme) && (path.is_empty() || path.ends_with('/'))
        })
}

pub(crate) fn change_schema(op: Op) -> Value {
    let mut schema = crate::app::document::file_change::schema(op);
    let source = if op == Op::Copy { "source" } else { "uri" };
    schema["properties"][source] = json!({"type":"string","maxLength":4224});
    schema["properties"]["expected_etag"] = json!({"type":["string","null"],"minLength":1,
        "description":"Pass the exact etag from file_info or file_read for versioned files."});
    if op == Op::Copy {
        schema["properties"]["destination"] = json!({"type":"string","maxLength":4224});
        schema["properties"]["name"] = json!({"type":"string","maxLength":500});
    }
    schema["required"]
        .as_array_mut()
        .unwrap()
        .retain(|v| v != "expected_revision" && v != "expected_lock_version");
    schema
}

fn parts(reference: &str) -> Result<(&str, &str), InferenceError> {
    reference.split_once("://").ok_or(INVALID)
}

fn decoded(path: &str) -> Result<String, InferenceError> {
    if path.is_empty() {
        return Ok(String::new());
    }
    let decoded = uri::relative_path(path).ok_or(INVALID)?;
    if decoded == "."
        || uri::encode(&decoded, b"/!$&'()*+,;=@:") != path.strip_suffix('/').unwrap_or(path)
    {
        return Err(INVALID);
    }
    Ok(decoded)
}

fn child(folder: &str, name: &str) -> Result<String, InferenceError> {
    let (_, path) = parts(folder)?;
    decoded(path)?;
    if !folder.ends_with('/') || crate::core::storage::display_name(name).as_deref() != Some(name) {
        return Err(INVALID);
    }
    Ok(format!("{folder}{}", uri::encode(name, b"!$&'()*+,;=@:")))
}

pub(crate) struct Change {
    client: connected::Transport,
    binding: MediaBinding,
    agent: i32,
    op: Option<Op>,
    source: String,
    target: String,
    args: Value,
}

enum Action {
    Put(Vec<u8>),
    Rename(Entry, String),
}

pub(crate) struct Ready {
    change: Change,
    action: Action,
    started: chrono::DateTime<chrono::Utc>,
}

impl Change {
    pub(crate) async fn prepare(
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
        op: Option<Op>,
        args: &Value,
        key: &Encryption,
    ) -> Result<Self, InferenceError> {
        if !allowed(tx, agent, user).await?
            || !authorize::lock_any(tx, user, None, &["FILE_EDIT"])
                .await
                .map_err(|_| STORAGE)?
        {
            return Err(DENIED);
        }
        let field = |key: &str| args[key].as_str().ok_or(INVALID);
        let source = field(match op {
            None => "path",
            Some(Op::Copy) => "source",
            _ => "uri",
        })?;
        let (scheme, path) = parts(source)?;
        let logical = decoded(path)?;
        if op.is_some() {
            if logical.is_empty()
                || field("expected_etag")?.is_empty()
                || args.get("expected_revision").is_some()
                || args.get("expected_lock_version").is_some()
            {
                return Err(INVALID);
            }
        }
        let target = match op {
            None => {
                if args.get("document_format").is_some() {
                    return Err(INVALID);
                }
                child(source, field("name")?)?
            }
            Some(Op::Copy) => {
                let name = args["name"]
                    .as_str()
                    .unwrap_or_else(|| logical.rsplit('/').next().unwrap_or_default());
                child(field("destination")?, name)?
            }
            Some(Op::Rename) => {
                let slash = source.trim_end_matches('/').rfind('/').ok_or(INVALID)?;
                let mut target = child(&source[..=slash], field("name")?)?;
                if source.ends_with('/') {
                    target.push('/')
                }
                target
            }
            _ => source.to_owned(),
        };
        let root = format!("{scheme}://");
        let binding = connected::binding(tx, agent, &root)
            .await
            .map_err(|_| STORAGE)?
            .ok_or(DENIED)?;
        if !connected::writable(tx, agent, &binding, source, Some(&target))
            .await
            .map_err(|_| STORAGE)?
        {
            return Err(DENIED);
        }
        let (_, client) = connected::bound_account(
            tx,
            agent,
            source,
            Some((binding.connection_id, &binding.stamp)),
            Some(key),
        )
        .await
        .map_err(|_| STORAGE)?
        .ok_or(DENIED)?;
        Ok(Self {
            client,
            binding,
            agent,
            op,
            source: source.into(),
            target,
            args: args.clone(),
        })
    }

    pub(crate) fn proof(&self) -> Value {
        json!({"eligible":true,"connection":self.binding.connection_id,"stamp":self.binding.stamp,
            "source":self.source,"target":self.target,"etag":self.args["expected_etag"]})
    }

    async fn require(&self, reference: &str, operation: &str) -> Result<Value, InferenceError> {
        let (scheme, path) = parts(reference)?;
        let item = self.client.info(scheme, path).await.map_err(|_| DENIED)?;
        if item["uri"] != reference
            || !item["capabilities"]
                .as_array()
                .is_some_and(|list| list.iter().any(|op| op == operation))
        {
            return Err(DENIED);
        }
        Ok(item)
    }

    pub(crate) async fn stage(self) -> Result<Ready, InferenceError> {
        let started = chrono::Utc::now();
        let operation = self.op.map_or("file_create", |op| op.tool().name);
        let item = self
            .require(&self.source, operation.trim_start_matches("file_"))
            .await?;
        let (_, path) = parts(&self.source)?;
        let expected = self.args["expected_etag"].as_str();
        if self.op.is_some() && item["etag"].as_str() != expected {
            return Err(INVALID);
        }
        let content = || self.args["content"].as_str().ok_or(INVALID);
        let action = match self.op {
            Some(Op::Rename) => {
                let entry = self
                    .client
                    .browse(path, false)
                    .await
                    .map_err(|_| DENIED)?
                    .pop()
                    .ok_or(DENIED)?;
                if entry.etag.as_deref() != expected {
                    return Err(INVALID);
                }
                Action::Rename(entry, self.args["name"].as_str().ok_or(INVALID)?.to_owned())
            }
            Some(Op::Append | Op::Edit | Op::Copy) => {
                if self.op == Some(Op::Copy) {
                    self.require(self.args["destination"].as_str().ok_or(INVALID)?, "create")
                        .await?;
                }
                let (_, version, mut bytes) =
                    self.client.read_bytes(path).await.map_err(|_| DENIED)?;
                if version.as_deref() != expected {
                    return Err(INVALID);
                }
                match self.op {
                    Some(Op::Edit) => {
                        bytes = crate::app::document::file_change::edit(
                            std::str::from_utf8(&bytes).map_err(|_| INVALID)?,
                            &self.args,
                            content()?,
                        )?
                        .into_bytes()
                    }
                    Some(Op::Append) => bytes.extend_from_slice(content()?.as_bytes()),
                    _ => {}
                }
                Action::Put(bytes)
            }
            None | Some(Op::Write) => {
                Action::Put(match self.args["encoding"].as_str().unwrap_or("utf-8") {
                    "utf-8" => content()?.as_bytes().to_vec(),
                    "base64" => STANDARD.decode(content()?).map_err(|_| INVALID)?,
                    _ => return Err(INVALID),
                })
            }
        };
        Ok(Ready {
            change: self,
            action,
            started,
        })
    }
}

impl Ready {
    pub(crate) async fn execute(&self, started: &mut bool) -> Result<Value, InferenceError> {
        let change = &self.change;
        let path = decoded(parts(&change.target)?.1)?;
        let name = path.rsplit('/').next().ok_or(INVALID)?;
        let op = change.op.map_or("file_create", |op| op.tool().name);
        *started = true;
        let result = match &self.action {
            Action::Rename(entry, name) => {
                change.client.mutate(entry, Some(name)).await.map(|_| None)
            }
            Action::Put(bytes) => {
                let version = match change.op {
                    None | Some(Op::Copy) => None,
                    _ => change.args["expected_etag"].as_str(),
                };
                change.client.put(&path, bytes.clone(), version).await
            }
        };
        let etag = match result {
            Ok(etag) => etag,
            Err(status) if status.is_client_error() => {
                *started = false;
                return Err(INVALID);
            }
            Err(_) => {
                return Err(InferenceError::Unavailable(
                    "File operation outcome unknown.",
                ));
            }
        };
        Ok(
            json!({"uri":change.target,"name":name,"operation":op.trim_start_matches("file_"),
            "source_uri":change.source,"moved":change.op==Some(Op::Rename),"etag":etag,
            "size":match &self.action {Action::Put(bytes)=>bytes.len() as u64,Action::Rename(entry,_)=>entry.size}}),
        )
    }

    pub(crate) async fn record(
        &self,
        tx: &mut Tx<'_>,
        value: &Value,
    ) -> Result<(), InferenceError> {
        let kind = if value["moved"] == true {
            "ResourceTransfer"
        } else {
            "ResourceMutation"
        };
        let change = &self.change;
        Observation {
            agent: change.agent,
            connection: change.binding.connection_id,
            stamp: &change.binding.stamp,
            started: self.started,
        }
        .enqueue(
            tx,
            json!({"kind":kind,"result":value,"recursive":false}),
            None,
        )
        .await
        .map_err(|_| STORAGE)?;
        Ok(())
    }
}
