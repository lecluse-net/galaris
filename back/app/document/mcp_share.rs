//! A single direct grant. Keep the approved recipient, the content version
//! and the effective policy in the same transaction as the signed receipt.
use super::{
    manager_projection::{SharingEdit, edit_document_intent},
    mcp_reads::{Sharing, sharing},
};
use crate::app::{
    inference::contracts::InferenceError,
    share::{Kind, SingleGrantUpdate, UpdateError},
};
use crate::core::{user::try_lock_account_sharing, websocket};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Specify exactly one document recipient.");
type Tx<'a> = Transaction<'a, Postgres>;
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(crate) fn schema() -> Value {
    let id = json!({"type":["integer","null"],"minimum":1});
    json!({"type":"object","additionalProperties":false,"required":["document_id"],"properties":{
        "document_id":{"type":"string","maxLength":64},"user_id":id,"team_id":id,"agent_id":id,
        "recipient":{"enum":["requester",null]},"access":{"enum":["edit","read","none",null]},
        "expected_lock_version":id
    }})
}

pub(crate) struct Change {
    pub agent: i32,
    pub user: i32,
    pub scope: String,
    pub work: Option<Uuid>,
}
struct Grant {
    document: Uuid,
    owner_manager: i32,
    current: Sharing,
    update: SingleGrantUpdate,
    proof: Value,
}
impl Change {
    async fn resolve(&self, tx: &mut Tx<'_>, args: &Value) -> Result<Grant, InferenceError> {
        let uri = args["document_id"].as_str().ok_or(INVALID)?.trim();
        let document =
            Uuid::parse_str(uri.strip_prefix("document://").unwrap_or(uri)).map_err(|_| INVALID)?;
        let mut target = None;
        for (field, kind) in [
            ("agent_id", Kind::Agent),
            ("team_id", Kind::Team),
            ("user_id", Kind::User),
        ] {
            if !args[field].is_null() {
                let id: i32 = serde_json::from_value(args[field].clone()).map_err(|_| INVALID)?;
                if target.replace((kind, id)).is_some() {
                    return Err(INVALID);
                }
            }
        }
        let shortcut = args["recipient"] == "requester";
        if shortcut {
            if target.is_some() {
                return Err(INVALID);
            }
            let id: i32 = sqlx::query_scalar(
                "SELECT requester_user_id FROM work WHERE id=$1 AND agent_id=$2
                AND parent_id IS NULL AND deleted_at IS NULL AND requester_user_id=$3 FOR SHARE",
            )
            .bind(self.work.ok_or(INVALID)?)
            .bind(self.agent)
            .bind(self.user)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
            target = Some((Kind::User, id));
        }
        let (kind, id) = target.ok_or(INVALID)?;
        let can_write = match args["access"].as_str() {
            Some("none") => None,
            Some("read") => Some(false),
            Some("edit") => Some(true),
            None => Some(!shortcut),
            _ => return Err(INVALID),
        };
        if !try_lock_account_sharing(tx).await.map_err(storage)? {
            return Err(DENIED);
        }
        let manager: i32 = sqlx::query_scalar(
            "SELECT a.user_id FROM documents d JOIN agents a ON a.id=d.owner_agent_id
            WHERE d.id=$1 AND a.deleted_at IS NULL AND NOT d.read_only AND d.deleted_at IS NULL
            FOR UPDATE OF d FOR SHARE OF a",
        )
        .bind(document)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
        let current = sharing(tx, document, self.user, self.agent, &self.scope).await?;
        if current.locked || !current.state.offers_recipient((kind, id)) {
            return Err(DENIED);
        }
        let expected = args["expected_lock_version"]
            .as_i64()
            .unwrap_or(i64::from(current.version));
        let state = json!(current.state);
        let recipient = state["options"]
            .as_array()
            .and_then(|options| {
                options
                    .iter()
                    .find(|p| p["kind"] == json!(kind) && p["id"] == id)
            })
            .ok_or(DENIED)?;
        let proof = json!({"eligible":expected==i64::from(current.version),"document":document,"version":current.version,
            "owner":current.owner,"manager":manager,"share":current.share,"recipient":recipient,"write":can_write});
        let update = SingleGrantUpdate {
            kind,
            id,
            can_write,
            expected_lock_version: current.version,
        };
        Ok(Grant {
            document,
            owner_manager: manager,
            current,
            update,
            proof,
        })
    }
    pub(crate) async fn snapshot(
        &self,
        tx: &mut Tx<'_>,
        args: &Value,
    ) -> Result<Value, InferenceError> {
        Ok(self.resolve(tx, args).await?.proof)
    }
    pub(crate) async fn apply(
        &self,
        tx: &mut Tx<'_>,
        args: &Value,
        before: &Value,
    ) -> Result<Value, InferenceError> {
        let Grant {
            document,
            owner_manager,
            current,
            update,
            proof,
        } = self.resolve(tx, args).await?;
        if proof != *before || proof["eligible"] != true {
            return Err(DENIED);
        }
        edit_document_intent(
            tx,
            document,
            Some(owner_manager),
            &current.state,
            SharingEdit::SetGrant(update),
        )
        .await
        .map_err(|e| match e {
            UpdateError::Database(_) => InferenceError::Storage,
            _ => DENIED,
        })?;
        super::sharing_level::advance_version(tx, self.user, document, current.version)
            .await
            .map_err(storage)?;
        super::realtime::publish_update(tx, document)
            .await
            .map_err(storage)?;
        websocket::notify(tx, crate::app::document::events::INVALIDATED, None, json!({}))
            .await
            .map_err(storage)?;
        let mut result = json!(
            sharing(tx, document, self.user, self.agent, &self.scope)
                .await?
                .state
        );
        result.as_object_mut().ok_or(DENIED)?.remove("options");
        result["document_id"] = json!(document);
        result["uri"] = json!(format!("document://{document}"));
        Ok(result)
    }
}
