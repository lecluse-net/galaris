//! A change enabled on a concrete Calendar account still needs the target
//! feed, event revision and (if applicable) automatic Process grant.
use super::*;
use grants::Change;
use uuid::Uuid;

impl Permit {
    async fn writable_target(
        &self,
        tx: &mut Tx<'_>,
        op: Change,
        args: &Value,
        lock: bool,
    ) -> Result<event_store::Feed, InferenceError> {
        let query: Query = serde_json::from_value(json!({
            "service_code":args["service_code"],"account_email":args["account_email"],
            "calendar_id":args["calendar_id"]
        }))
        .map_err(|_| INVALID)?;
        let account = self.select(&query)?;
        let ids = self.connections_for(tx, account).await?;
        let id = query.calendar_id.ok_or(INVALID)?;
        let feed = event_store::delegated_feed(tx, &ids, id, lock)
            .await
            .map_err(storage)?
            .ok_or(INVALID)?;
        if !feed.active
            || !feed.connection_active
            || (op == Change::Action && !feed.actions_enabled)
            || (op != Change::Action && !feed.writable)
            || (feed.agent_id.ok_or(InferenceError::Forbidden)? != self.agent
                && (!args["process_code"].is_null()
                    || args["clear_process"] == true
                    || !args["contact_id"].is_null()
                    || args["clear_contact"] == true))
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(feed)
    }

    pub(super) async fn write_enabled(
        &self,
        tx: &mut Tx<'_>,
        op: Change,
        args: Value,
        key: &Encryption,
        operation: Uuid,
    ) -> Result<Value, InferenceError> {
        use sqlx::Acquire;
        let mut savepoint = tx.begin().await.map_err(storage)?;
        let feed = self
            .writable_target(&mut savepoint, op, &args, true)
            .await?;
        let result = Box::pin(change::apply_locked(
            &mut savepoint,
            key,
            feed,
            op,
            args,
            operation,
        ))
        .await?;
        savepoint.commit().await.map_err(storage)?;
        Ok(result)
    }

    pub(super) async fn verify_enabled(
        &self,
        tx: &mut Tx<'_>,
        op: Change,
        mut args: Value,
        result: &Value,
    ) -> Result<(), InferenceError> {
        let feed = self.writable_target(tx, op, &args, false).await?;
        let uid = if op == Change::Action {
            &args["uid"]
        } else {
            &result["uid"]
        };
        let event =
            event_store::by_uid(tx, feed.id, uid.as_str().ok_or(InferenceError::Forbidden)?)
                .await
                .map_err(domain)?
                .ok_or(InferenceError::Forbidden)?;
        if event.conflict || event.deleted && op != Change::Delete {
            return Err(InferenceError::Forbidden);
        }
        if op == Change::Action {
            // The journal already authenticated the exact action and response.
            // A later edit must not cause another read of the instructions.
            let denied = InferenceError::Forbidden;
            let action: Uuid = serde_json::from_value(result["id"].clone()).map_err(|_| denied)?;
            if result["event_id"] != json!(event.id)
                || (!args["action_id"].is_null() && args["action_id"] != result["id"])
            {
                return Err(denied);
            }
            return super::super::execution_read::lock_action_revision(tx, event.id, action)
                .await.map_err(storage)?.map(drop).ok_or(denied);
        }
        if op == Change::Update
            && change::resolve_schedule(tx, self.agent, &mut args).await?
            && (args["process_definition_id"] != json!(event.process_definition_id)
                || event.process_definition_id.is_some() != event.process_scheduled_by_agent)
        {
            return Err(InferenceError::Forbidden);
        }
        // The authorized mutation is sealed. Keep the event identity and
        // access to linked resources live without comparing changing fields.
        if result["event_id"] != json!(event.id)
            || result["calendar_id"] != feed.id
            || result["contact_id"] != json!(event.contact_id)
        {
            return Err(InferenceError::Forbidden);
        }
        if !result["process_code"].is_null() || !result["process_label"].is_null() {
            let process = event.process_definition_id.ok_or(InferenceError::Forbidden)?;
            let agent = feed.agent_id.ok_or(InferenceError::Forbidden)?;
            let option = crate::app::process::scheduled_definition::options(tx, agent, Some(process))
                .await.map_err(storage)?.pop().ok_or(InferenceError::Forbidden)?;
            if result["process_code"] != json!(option.code) {
                return Err(InferenceError::Forbidden);
            }
        }
        Ok(())
    }
}
