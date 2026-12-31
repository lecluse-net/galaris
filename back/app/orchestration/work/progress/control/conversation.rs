//! A Chat command is bound to an exact revision observed in this round.
//! Its actor is the authenticated participant, not the target Work's owner.
use super::*;
use crate::app::orchestration::work::{native_read::Scope, native_text::retry};

pub(crate) struct ConversationControl {
    pub(crate) room: Uuid,
    pub(crate) agent: i32,
    pub(crate) requester: i32,
    pub(crate) connection: i32,
    pub(crate) op: WorkControl,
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
        // The journal seals the outcome. A scheduler transition or a later
        // command can already have changed the live projection. Reauthorize
        // the exact Work just like a sealed work_get, without replaying it.
        let args = json!({"work_id": format!("galaris://work/{id}")});
        super::super::conversation::verify(
            db,
            self.agent,
            self.connection,
            self.room,
            false,
            args.as_object().ok_or(InferenceError::Storage)?,
            result,
        )
        .await
    }

    pub(crate) async fn apply(
        &self,
        db: &mut Tx<'_>,
        id: Uuid,
        observed_revision: i32,
        repeated: bool,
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
        let mut successor = None;
        if self.op == WorkControl::Resume && !root.paused {
            if !repeated {
                let scope = Scope { user: self.requester, global: false };
                let queued = if root.status == "ERROR" {
                    match retry::enqueue(&mut tx, scope, None, id, root.revision).await {
                        Ok(()) => true,
                        Err(LaunchError::Unsupported) => false,
                        Err(error) => return Err(launch_error(error)),
                    }
                } else {
                    false
                };
                if !queued {
                    let next = crate::app::orchestration::work::native_create::reissue(
                        &mut tx, scope, None, id, root.revision,
                    ).await.map_err(launch_error)?;
                    if !root.terminal() {
                        native_control::force_terminate(
                            &mut tx, scope, id, "Superseded by a new attempt.",
                        ).await.map_err(launch_error)?;
                    }
                    successor = Some(next);
                }
                crate::app::work::control::publish(&mut tx, id).await.map_err(storage)?;
                action = "retried";
            }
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
                        if hold(&mut tx, row, self.requester, "user", false).await? && row.id == id
                        {
                            action = "resumed";
                        }
                    }
                }
            }
        }
        let mut current = self.current(&mut tx, id).await?;
        if self.op == WorkControl::Resume {
            current["action"] = json!(action);
            if let Some(next) = successor {
                current["new_work_uri"] = json!(format!("galaris://work/{next}"));
            }
            let reason = match (action, current["operational_state"].as_str()) {
                ("unchanged", _) if repeated => Some("This command was already handled in this round."),
                (_, Some("WAITING")) => Some(
                    "An automatic wait is still active.",
                ),
                ("unchanged", Some("QUEUED")) => Some("The Work is already queued."),
                ("unchanged", Some("RUNNING")) => Some("The Work is already running."),
                ("unchanged", _) if root.terminal() => Some("The Work is already complete."),
                ("unchanged", _) => Some("No manual hold can be released."),
                _ => None,
            };
            if let Some(reason) = reason {
                current["reason"] = json!(reason);
            }
        }
        self.authorized(&mut tx).await?;
        tx.commit().await.map_err(storage)?;
        Ok(Value::String(current.to_string()))
    }
}
