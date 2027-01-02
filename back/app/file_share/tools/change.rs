//! A reviewed change binds the live account and both locators. The transport
//! receives only validated names and the version returned by the file service.
use super::*;
use crate::app::file_share::{
    console_browser::uri, media_console::MediaBinding, observations::Observation,
};
use crate::app::file_share::locator::Entry;
use base64::{Engine, engine::general_purpose::STANDARD};
use super::FileChange as Op;

pub(crate) fn connected_change(args: &Value) -> bool {
    args.get("uri")
        .or_else(|| args.get("source"))
        .and_then(Value::as_str)
        .and_then(|reference| reference.split_once("://"))
        .is_some_and(|(scheme, _)| archive_read::service_scheme(scheme))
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
    let mut schema = crate::app::file_share::providers::document::file_change::schema(op);
    let source = if op == Op::Copy { "source" } else { "uri" };
    schema["properties"][source] = json!({"type":"string"});
    schema["properties"]["expected_etag"] = json!({"type":["string","null"],"minLength":1,
        "description":"Use the exact etag from file_info or file_read. Required for in-place writes and edits."});
    if op == Op::Rename || op == Op::Copy {
        schema["properties"]["name"] = json!({"type":"string","minLength":1});
    }
    for key in ["expected_revision", "expected_lock_version"] {
        if let Some(value) = schema["properties"].get_mut(key) {
            value["type"] = json!(["integer", "null"]);
        }
    }
    if op == Op::Copy {
        schema["properties"]["destination"] = json!({"type":"string"});
        schema["properties"]["overwrite"] = json!({"type":"boolean","default":false});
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
    if decoded == "." || path.contains('\\') {
        return Err(INVALID);
    }
    Ok(decoded)
}

fn child(folder: &str, name: &str) -> Result<String, InferenceError> {
    let (_, path) = parts(folder)?;
    decoded(path)?;
    if !folder.ends_with('/') || uri::rename_name(name).as_deref() != Some(name) {
        return Err(INVALID);
    }
    Ok(format!("{folder}{}", uri::encode(name, b"!$&'()*+,;=@:")))
}

pub(crate) struct Change {
    client: connected::Transport,
    binding: MediaBinding,
    destination: Option<(MediaBinding, connected::Transport)>,
    agent: i32,
    op: Option<Op>,
    source: String,
    target: String,
    args: Value,
    approved_copy: Option<Value>,
}

enum Action {
    Put(Vec<u8>),
    Rename(Entry, String),
}

pub(crate) struct Ready {
    change: Change,
    action: Action,
    write_version: Option<String>,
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
        if op.is_some() && logical.is_empty() {
            return Err(INVALID);
        }
        let target = match op {
            None => child(source, field("name")?)?,
            Some(Op::Copy) => {
                let name = args["name"]
                    .as_str()
                    .unwrap_or_else(|| logical.rsplit('/').next().unwrap_or_default());
                let destination = field("destination")?;
                if destination.ends_with('/') {
                    child(destination, name)?
                } else {
                    decoded(parts(destination)?.1)?;
                    destination.to_owned()
                }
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
        let destination = if op == Some(Op::Copy) && parts(&target)?.0 != scheme {
            let (other, client) = connected::bound_account(tx, agent, &target, None, Some(key))
                .await
                .map_err(|_| STORAGE)?
                .ok_or(DENIED)?;
            if !connected::writable(tx, agent, &other, &target, None)
                .await
                .map_err(|_| STORAGE)?
            {
                return Err(DENIED);
            }
            Some((other, client))
        } else {
            None
        };
        if !connected::writable(tx, agent, &binding, source, destination.is_none().then_some(target.as_str()))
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
        // Bind the version the caller edited before requesting approval.
        // Content-addressed uploads create a new blob and need no precondition.
        if matches!(op, Some(Op::Write | Op::Edit)) {
            client
                .write_version(args["expected_etag"].as_str().filter(|v| !v.trim().is_empty()))
                .map_err(|_| InferenceError::InvalidRequest(
                    "Read the file and pass its expected_etag before replacing or editing it.",
                ))?;
        }
        let mut change = Self {
            client,
            binding,
            destination,
            agent,
            op,
            source: source.into(),
            target,
            args: args.clone(),
            approved_copy: None,
        };
        if op == Some(Op::Copy) && !field("destination")?.ends_with('/') {
            let (binding, client) = change.destination();
            let (_, path) = parts(&change.target)?;
            if client.named_collection(path).is_some() {
                let name = args["name"]
                    .as_str()
                    .unwrap_or_else(|| logical.rsplit('/').next().unwrap_or_default());
                let target = child(&format!("{}/", change.target), name)?;
                if !connected::writable(tx, agent, binding, &target, None)
                    .await
                    .map_err(|_| STORAGE)?
                {
                    return Err(DENIED);
                }
                change.target = target;
            } else if let Some(name) = args["name"].as_str()
                && Some(name) != decoded(path)?.rsplit('/').next()
            {
                return Err(INVALID);
            }
        }
        Ok(change)
    }

    pub(crate) fn proof(&self) -> Value {
        let mut proof = json!({"eligible":true,"connection":self.binding.connection_id,"stamp":self.binding.stamp,
            "source":self.source,"target":self.target,"etag":self.args["expected_etag"]});
        if let Some((binding, _)) = &self.destination {
            proof["destination"] =
                json!({"connection":binding.connection_id,"stamp":binding.stamp});
        }
        proof
    }

    fn destination(&self) -> (&MediaBinding, &connected::Transport) {
        self.destination
            .as_ref()
            .map(|(binding, client)| (binding, client))
            .unwrap_or((&self.binding, &self.client))
    }

    fn check(item: &Value, reference: &str, operation: &str) -> Result<(), InferenceError> {
        let (scheme, path) = parts(reference)?;
        let (returned, locator) = parts(item["uri"].as_str().ok_or(DENIED)?)?;
        if scheme != returned
            || decoded(locator)? != decoded(path)?
            || !item["capabilities"]
                .as_array()
                .is_some_and(|list| list.iter().any(|op| op == operation))
        {
            return Err(DENIED);
        }
        Ok(())
    }

    async fn require(
        client: &connected::Transport,
        reference: &str,
        operation: &str,
    ) -> Result<Value, InferenceError> {
        let (scheme, path) = parts(reference)?;
        let item = client.info(scheme, path).await.map_err(|_| DENIED)?;
        Self::check(&item, reference, operation)?;
        Ok(item)
    }

    async fn copy_version(&self) -> Result<Option<String>, InferenceError> {
        let (_, client) = self.destination();
        let (scheme, path) = parts(&self.target)?;
        if self.args["overwrite"] == true {
            match client.info(scheme, path).await {
                Ok(item) => {
                    Self::check(&item, &self.target, "write")?;
                    return client
                        .write_version(item["etag"].as_str())
                        .map_err(|_| DENIED);
                }
                Err(axum::http::StatusCode::NOT_FOUND) => (),
                Err(_) => return Err(DENIED),
            }
        }
        let slash = self.target.rfind('/').ok_or(INVALID)?;
        Self::require(client, &self.target[..=slash], "create").await?;
        Ok(None)
    }

    pub(crate) async fn observe_copy(&self) -> Result<Value, InferenceError> {
        if self.op != Some(Op::Copy) || self.args["overwrite"] != true {
            return Err(INVALID);
        }
        let etag = self.copy_version().await?;
        Ok(json!({"binding": self.proof(), "etag": etag}))
    }

    pub(crate) fn bind_copy(&mut self, observed: Value) -> Result<(), InferenceError> {
        if observed["binding"] != self.proof()
            || !matches!(observed.get("etag"), Some(Value::String(_) | Value::Null))
        {
            return Err(DENIED);
        }
        self.approved_copy = Some(observed);
        Ok(())
    }

    pub(crate) async fn stage(self) -> Result<Ready, InferenceError> {
        let started = chrono::Utc::now();
        let operation = self.op.map_or("file_create", |op| op.tool().name);
        let item = Self::require(&self.client, &self.source, operation.trim_start_matches("file_"))
            .await?;
        let (_, path) = parts(&self.source)?;
        let expected = item["etag"].as_str();
        // Recheck the approved version. An append can use the current version
        // because it reads the live content and writes conditionally.
        for (argument, field) in [
            ("expected_etag", "etag"),
            ("expected_revision", "revision"),
            ("expected_lock_version", "lock_version"),
        ] {
            if !self.args[argument].is_null() && self.args[argument] != item[field] {
                return Err(INVALID);
            }
        }
        let write_version = match self.op {
            Some(Op::Copy) => {
                let live = self.copy_version().await?;
                if self.args["overwrite"] == true {
                    let approved = self.approved_copy.as_ref().ok_or(DENIED)?;
                    if live.as_deref() != approved["etag"].as_str() {
                        return Err(InferenceError::InvalidRequest(
                            "The copy destination changed after approval was requested.",
                        ));
                    }
                }
                // The provider also enforces this version (or create-only)
                // atomically, including changes while reading the source.
                live
            }
            Some(Op::Write | Op::Edit) => self.client
                .write_version(self.args["expected_etag"].as_str())
                .map_err(|_| INVALID)?,
            Some(Op::Append) => {
                self.client.write_version(expected).map_err(|_| DENIED)?
            }
            _ => None,
        };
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
                let (_, version, mut bytes) =
                    self.client.read_bytes(path).await.map_err(|_| DENIED)?;
                if !self.args["expected_etag"].is_null() && version.as_deref() != expected
                    || version
                        .as_deref()
                        .is_some_and(|live| expected.is_some_and(|v| v != live))
                {
                    return Err(INVALID);
                }
                match self.op {
                    Some(Op::Edit) => {
                        bytes = crate::app::file_share::providers::document::file_change::edit(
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
            write_version,
            started,
        })
    }
}

impl Ready {
    pub(crate) async fn execute(&self, started: &mut bool) -> Result<Value, InferenceError> {
        let change = &self.change;
        let (scheme, encoded) = parts(&change.target)?;
        let path = decoded(encoded)?;
        let name = path.rsplit('/').next().ok_or(INVALID)?;
        let op = change.op.map_or("file_create", |op| op.tool().name);
        *started = true;
        let result = match &self.action {
            Action::Rename(entry, name) => {
                change.client.mutate(entry, Some(name)).await.map(|_| (None, None))
            }
            Action::Put(bytes) => {
                change
                    .destination()
                    .1
                    .put(encoded, &path, bytes.clone(), self.write_version.as_deref())
                    .await
            }
        };
        let (etag, created) = match result {
            Ok(result) => result,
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
        let target = created
            .as_deref()
            .map(|logical| format!("{scheme}://{}", uri::encode(logical, b"/!$&'()*+,;=@:")));
        Ok(
            json!({"uri":target.as_ref().unwrap_or(&change.target),"name":name,"operation":op.trim_start_matches("file_"),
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
            connection: change.destination().0.connection_id,
            stamp: &change.destination().0.stamp,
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
