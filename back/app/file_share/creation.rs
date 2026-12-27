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

    use base64::{Engine, engine::general_purpose::STANDARD};

    const INVALID: InferenceError =
        InferenceError::InvalidRequest("Invalid private file name, content or encoding.");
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

    pub(super) struct Input {
        name: String,
        bytes: Vec<u8>,
        media: &'static str,
    }

    fn decode(args: &Value) -> Result<Input, InferenceError> {
        let name = args["name"]
            .as_str()
            .and_then(storage::display_name)
            .ok_or(INVALID)?;
        let content = match args.get("content") {
            Some(value) => value.as_str().ok_or(INVALID)?,
            None => "",
        };
        let (bytes, media) = match args.get("encoding").map(Value::as_str) {
            None | Some(Some("utf-8")) => (content.as_bytes().to_vec(), "text/plain"),
            Some(Some("base64")) => (
                STANDARD.decode(content).map_err(|_| INVALID)?,
                mime_guess::from_path(&name)
                    .first_raw()
                    .unwrap_or("application/octet-stream"),
            ),
            _ => return Err(INVALID),
        };
        Ok(Input { name, bytes, media })
    }

    #[test]
    fn private_file_payloads_accept_binary_empty_and_long_content() {
        use serde_json::json;
        let file = |value| decode(&value).unwrap();
        let data = file(
            json!({"name":" raw.bin ", "encoding":"base64", "content":"AP8=", "document_format":"text"}),
        );
        assert_eq!(data.name, "raw.bin");
        assert_eq!(data.bytes, [0, 255]);
        for value in ["".into(), "  ".into(), "a\0b".into(), "é".repeat(1_000_001)] {
            assert_eq!(
                file(json!({"name":"sample.txt","content":value})).bytes,
                value.as_bytes()
            );
        }
        assert!(decode(&json!({"name":"raw.bin","encoding":"base64","content":"?"})).is_err());
    }

    pub(super) async fn input(
        tx: &mut Tx<'_>,
        agent: i32,
        requester: Option<i32>,
        args: &Value,
    ) -> Result<Input, InferenceError> {
        if !managed::allowed(tx, agent, requester.ok_or(DENIED)?, true).await? {
            return Err(DENIED);
        }
        decode(args)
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
        let Input { name, bytes, media } = input(tx, agent, requester, args).await?;
        let size = bytes.len();
        let root = storage::configured_file_root().ok_or(DENIED)?;
        let uri = managed::create(
            tx,
            &root,
            managed::Create {
                id: identity(agent, origin, operation),
                agent_id: agent,
                name: &name,
                media_type: media,
                content: bytes,
            },
        )
        .await
        .map_err(failure)?;
        Ok((
            serde_json::json!({"uri":uri,"operation":"create","state":"created","name":name,
            "size":size,"revision":null,"media_type":media,"immutable":true}),
            name,
        ))
    }

    pub(super) async fn verify(
        tx: &mut Tx<'_>,
        agent: i32,
        origin: Origin,
        operation: Uuid,
        input: Input,
        uri: &str,
    ) -> Result<(), InferenceError> {
        let id = identity(agent, origin, operation);
        if managed::file_id(uri) != Some(id) {
            return Err(DENIED);
        }
        let root = storage::configured_file_root().ok_or(DENIED)?;
        // Renaming the file later does not invalidate its creation receipt.
        if !managed::prove_owned(
            tx,
            &root,
            agent,
            id,
            input.bytes.len(),
            Sha256::digest(&input.bytes).into(),
            input.media,
        )
        .await
        .map_err(failure)?
        {
            return Err(DENIED);
        }
        Ok(())
    }
}
