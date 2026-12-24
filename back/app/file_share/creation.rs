//! Native file_create destinations share the same approval and receipt path.
use crate::app::{document::work_files::data, harness::contracts::InferenceError};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy)]
pub(crate) enum Origin {
    Work(Uuid),
    Deep(Uuid),
}

pub(crate) async fn validate(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: Option<i32>,
    args: &Value,
) -> Result<(), InferenceError> {
    #[cfg(target_os = "linux")]
    if args["path"] == "file://" {
        return private::input(tx, agent, requester, args).await.map(drop);
    }
    data::validate_creation(tx, args.clone()).await
}

pub(crate) async fn create(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: Option<i32>,
    origin: Origin,
    operation: Uuid,
    args: Value,
) -> Result<(Value, String), InferenceError> {
    #[cfg(target_os = "linux")]
    if args["path"] == "file://" {
        return private::publish(tx, agent, requester, origin, operation, &args).await;
    }
    match origin {
        Origin::Work(work) => data::create(tx, agent, work, operation, args).await,
        Origin::Deep(submission) => data::create_deep(tx, agent, submission, operation, args).await,
    }
}

pub(crate) async fn verify(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: Option<i32>,
    origin: Origin,
    operation: Uuid,
    args: &Value,
    uri: &str,
) -> Result<(), InferenceError> {
    #[cfg(target_os = "linux")]
    if args["path"] == "file://" {
        let input = private::input(tx, agent, requester, args).await?;
        return private::verify(tx, agent, origin, operation, input, uri).await;
    }
    match origin {
        Origin::Work(work) => data::verify(tx, agent, work, operation, uri).await,
        Origin::Deep(submission) => data::verify_deep(tx, agent, submission, operation, uri).await,
    }
}

#[cfg(target_os = "linux")]
mod private {
    use super::*;
    use crate::{app::file_share::managed, core::storage};
    use sha2::{Digest, Sha256};

    const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid private text file.");
    const DENIED: InferenceError = InferenceError::Forbidden;

    fn identity(agent: i32, origin: Origin, operation: Uuid) -> Uuid {
        let (kind, id) = match origin {
            Origin::Work(id) => ("work", id),
            Origin::Deep(id) => ("deep", id),
        };
        Uuid::new_v5(
            &operation,
            format!("file-create:v1:{agent}:{kind}:{id}").as_bytes(),
        )
    }

    pub(super) async fn input<'a>(
        tx: &mut Tx<'_>,
        agent: i32,
        requester: Option<i32>,
        args: &'a Value,
    ) -> Result<(&'a str, &'a str), InferenceError> {
        if !managed::allowed(tx, agent, requester.ok_or(DENIED)?, true).await? {
            return Err(DENIED);
        }
        let name = args["name"].as_str().ok_or(INVALID)?;
        let text = args["content"].as_str().ok_or(INVALID)?;
        if args.get("document_format").is_some()
            || args.get("encoding").is_some_and(|v| v != "utf-8")
            || name.trim().is_empty()
            || name.trim() != name
            || name.chars().count() > 512
            || name.contains(['/', '\\'])
            || matches!(name, "." | "..")
            || name.chars().any(char::is_control)
            || text.trim().is_empty()
            || text.contains('\0')
            || text.len() > 2_000_000
        {
            return Err(INVALID);
        }
        Ok((name, text))
    }

    fn failure(error: managed::ManagedError) -> InferenceError {
        match error {
            managed::ManagedError::Invalid => INVALID,
            managed::ManagedError::Unavailable => DENIED,
            _ => InferenceError::Storage,
        }
    }

    pub(super) async fn publish(
        tx: &mut Tx<'_>,
        agent: i32,
        requester: Option<i32>,
        origin: Origin,
        operation: Uuid,
        args: &Value,
    ) -> Result<(Value, String), InferenceError> {
        let (name, text) = input(tx, agent, requester, args).await?;
        let root = storage::configured_file_root().ok_or(DENIED)?;
        let uri = managed::create(
            tx,
            &root,
            managed::Create {
                id: identity(agent, origin, operation),
                agent_id: agent,
                name,
                media_type: "text/plain",
                content: text.as_bytes().to_vec(),
            },
        )
        .await
        .map_err(failure)?;
        Ok((
            serde_json::json!({"uri":uri,"operation":"create","state":"created","name":name,
            "size":text.len(),"revision":null,"media_type":"text/plain","immutable":true}),
            name.into(),
        ))
    }

    pub(super) async fn verify(
        tx: &mut Tx<'_>,
        agent: i32,
        origin: Origin,
        operation: Uuid,
        (name, text): (&str, &str),
        uri: &str,
    ) -> Result<(), InferenceError> {
        let id = identity(agent, origin, operation);
        if managed::file_id(uri) != Some(id) {
            return Err(DENIED);
        }
        let root = storage::configured_file_root().ok_or(DENIED)?;
        let file = managed::open_owned(tx, &root, agent, id)
            .await
            .map_err(failure)?;
        if file.name != name
            || !managed::prove_owned(
                tx,
                &root,
                agent,
                id,
                text.len(),
                Sha256::digest(text).into(),
                "text/plain",
            )
            .await
            .map_err(failure)?
        {
            return Err(DENIED);
        }
        Ok(())
    }
}
