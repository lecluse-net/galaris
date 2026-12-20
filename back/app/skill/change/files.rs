//! Directory and database mutations settle as a unit under the Skill catalogue lock.
use super::*;
use crate::app::skill::{ownership, storage};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::app::skill::archives::Files;
mod auxiliary;
pub(super) use auxiliary::Auxiliary;

pub(super) async fn digest(
    entry: &Value,
    change: Option<Auxiliary>,
) -> Result<(String, bool), InferenceError> {
    let code = entry["code"].as_str().ok_or(DENIED)?.to_owned();
    if storage::system(&code) || !storage::valid_code(&code) {
        return Err(DENIED);
    }
    let owner = entry["owner"]
        .as_i64()
        .map(|_| id(&entry["owner"]))
        .transpose()?;
    tokio::task::spawn_blocking(move || {
        let package = Library::default()
            .package(&code, owner)
            .map_err(|_| DENIED)?;
        let files = package.snapshot().map_err(|_| DENIED)?;
        if !files.contains_key("SKILL.md") {
            return Err(DENIED);
        }
        let available = change.is_some_and(|op| op.eligible(&files));
        Ok((fingerprint(&files), available))
    })
    .await
    .map_err(|_| InferenceError::Storage)?
}

fn fingerprint(files: &Files) -> String {
    let mut hash = Sha256::new();
    for (name, data) in files {
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name.as_bytes());
        hash.update((data.len() as u64).to_be_bytes());
        hash.update(data);
    }
    format!("{:x}", hash.finalize())
}

pub(crate) struct Pending {
    removal: Option<storage::Change>,
    release: Option<Uuid>,
}
impl Pending {
    pub(in crate::app::skill) fn package(change: storage::Change) -> Self {
        Self {
            removal: Some(change),
            release: None,
        }
    }

    pub(crate) async fn commit(self, mut tx: Tx<'_>, pool: &PgPool) -> Result<(), InferenceError> {
        crate::core::store::stage(&mut tx, &["skills"]).await.map_err(db)?;
        match tx.commit().await {
            Ok(()) => {
                crate::core::store::invalidate(pool, &["skills"]);
                if let Some(change) = self.removal {
                    change.commit();
                }
                if let Some(id) = self.release
                    && cleanup(pool, id).await.is_err()
                {
                    tracing::warn!(operation=%id,"Skill ownership cleanup deferred");
                }
                Ok(())
            }
            Err(error) => {
                if !matches!(error, sqlx::Error::Database(_))
                    && let Some(change) = self.removal
                {
                    change.keep_for_recovery();
                }
                Err(db(error))
            }
        }
    }
}
async fn cleanup(pool: &PgPool, id: Uuid) -> Result<(), InferenceError> {
    let mut tx = pool.begin().await.map_err(db)?;
    service::lock_catalogue(&mut tx).await.map_err(db)?;
    ownership::recover_pending(&mut tx, &Library::default(), Some(id))
        .await
        .map_err(|_| InferenceError::Storage)?;
    tx.commit().await.map_err(db)
}

pub(crate) async fn stage(
    tx: &mut Tx<'_>,
    caller: i32,
    op: Change,
    args: &Value,
    state: &Value,
) -> Result<(Value, Pending), InferenceError> {
    let entry = &state["entry"];
    let key = id(&entry["id"])?;
    let user = id(&state["manager"])?;
    let global = state["global"] == true;
    if op.auxiliary() {
        return Auxiliary::parse(op, args)?.stage(tx, key, state).await;
    }
    if op == Change::Release {
        let operation =
            serde_json::from_value(args["operation_id"].clone()).map_err(|_| INVALID)?;
        let request = ownership::Request {
            id: operation,
            skill: key,
            actor: user,
            actor_agent: Some(caller),
            global,
            expected_revision: id(&args["expected_revision"])?,
            new_code: args["new_code"].as_str().map(str::to_owned),
            operation: ownership::Operation::Release,
        };
        let staged = ownership::stage(tx, &Library::default(), &request)
            .await
            .map_err(|e| match e {
                ownership::Error::Storage(_) => InferenceError::Storage,
                _ => DENIED,
            })?;
        return Ok((
            json!(staged.result),
            Pending {
                removal: None,
                release: Some(operation),
            },
        ));
    }
    if op != Change::Delete || state["eligible"] != true || entry["deleted"] == true {
        return Err(DENIED);
    }
    let owner = if entry["owner"].is_null() {
        None
    } else {
        Some(id(&entry["owner"])?)
    };
    let code = entry["code"].as_str().ok_or(DENIED)?.to_owned();
    let result = if owner.is_some() {
        let row = personal::detail(tx, &personal::Scope { user, global }, key, false)
            .await
            .map_err(db)?
            .ok_or(DENIED)?;
        let revision = personal::update(tx, &row, None, None, true, user)
            .await
            .map_err(db)?;
        json!(row.reference(revision))
    } else {
        service::delete_shared(tx, key, user).await.map_err(db)?;
        let revision: i32 = sqlx::query_scalar(
            "UPDATE public.skills SET revision=revision+1 WHERE id=$1 RETURNING revision",
        )
        .bind(key)
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?;
        json!({"id":key,"code":code,"owner_agent_id":null,"kind":"generic","revision":revision,"uri":format!("galaris://skill/{code}/")})
    };
    let change = tokio::task::spawn_blocking(move || Library::default().remove(&code, owner))
        .await
        .map_err(|_| InferenceError::Storage)?
        .map_err(|_| DENIED)?
        .ok_or(DENIED)?;
    Ok((
        result,
        Pending {
            removal: Some(change),
            release: None,
        },
    ))
}
