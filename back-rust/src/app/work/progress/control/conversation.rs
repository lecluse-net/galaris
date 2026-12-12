//! A Chat command is bound to an exact revision observed in this round.
//! Its actor is the authenticated participant, not the target Work's owner.
use super::*;
use crate::app::work::{native_read::Scope, native_text::retry};

pub(crate) struct ConversationControl {
    pub(crate) room: Uuid,
    pub(crate) agent: i32,
    pub(crate) requester: i32,
    pub(crate) connection: i32,
    pub(crate) op: WorkControl,
}

fn launch_error(err: LaunchError) -> InferenceError {
    match err {
        LaunchError::Storage(_) => InferenceError::Storage,
        _ => UNAVAILABLE,
    }
}

impl ConversationControl {
    pub(crate) async fn authorized(&self, db: &mut Tx<'_>) -> Result<(), InferenceError> {
        if authorize::lock_any(db, self.requester, None, &["WORK_EDIT"])
            .await
            .map_err(storage)?
        {
            Ok(())
        } else {
            Err(InferenceError::Forbidden)
        }
    }

    async fn current(&self, db: &mut Tx<'_>, id: Uuid) -> Result<Value, InferenceError> {
        let args = json!({"work_id": format!("galaris://work/{id}")});
        let text = super::super::conversation::read(
            db,
            self.agent,
            self.connection,
            self.room,
            false,
            args.as_object().ok_or(InferenceError::Storage)?,
        )
        .await?;
        serde_json::from_str(text.as_str().ok_or(InferenceError::Storage)?)
            .map_err(|_| InferenceError::Storage)
    }

    pub(crate) async fn verify(
        &self,
        db: &mut Tx<'_>,
        id: Uuid,
        result: &Value,
    ) -> Result<(), InferenceError> {
        self.authorized(db).await?;
        let current = self.current(db, id).await?;
        let mut saved: Value =
            serde_json::from_str(result.as_str().ok_or(InferenceError::Forbidden)?)
                .map_err(|_| InferenceError::Forbidden)?;
        let fields = saved.as_object_mut().ok_or(InferenceError::Forbidden)?;
        fields.remove("action");
        if saved != current {
            return Err(InferenceError::Forbidden);
        }
        Ok(())
    }

    pub(crate) async fn apply(
        &self,
        db: &mut Tx<'_>,
        id: Uuid,
        observed_revision: i32,
    ) -> Result<Value, InferenceError> {
        self.authorized(db).await?;
        let mut tx = db.begin().await.map_err(storage)?;
        let rows = tree(&mut tx, id, Uuid::nil()).await?;
        let root = &rows[0];
        let before = self.current(&mut tx, id).await?;
        if root.revision != observed_revision || before["revision"] != observed_revision {
            return Err(UNAVAILABLE);
        }
        let mut action = "unchanged";
        if self.op == WorkControl::Resume && root.status == "ERROR" {
            // Only a retry compatible with the persisted internal request is admissible.
            retry::enqueue(
                &mut tx,
                Scope {
                    user: self.requester,
                    global: false,
                },
                id,
                root.revision,
            )
            .await
            .map_err(launch_error)?;
            action = "retried";
        } else if !root.terminal() {
            for row in rows.iter().rev().filter(|w| !w.terminal()) {
                if !row.native {
                    return Err(UNAVAILABLE);
                }
                match self.op {
                    WorkControl::Cancel => native_control::cancel_in(
                        &mut tx,
                        row.id,
                        self.requester,
                        true,
                        row.revision,
                        "Stopped from Chat.",
                        true,
                    )
                    .await
                    .map_err(launch_error)?,
                    WorkControl::Pause => {
                        hold(&mut tx, row, self.requester, "user", true).await?;
                    }
                    WorkControl::Resume => {
                        if hold(&mut tx, row, self.requester, "user", false).await? {
                            action = "resumed";
                        }
                    }
                }
            }
        }
        let mut current = self.current(&mut tx, id).await?;
        if self.op == WorkControl::Resume {
            current["action"] = json!(action);
        }
        self.authorized(&mut tx).await?;
        tx.commit().await.map_err(storage)?;
        Ok(Value::String(current.to_string()))
    }
}
