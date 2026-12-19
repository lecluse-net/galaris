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
    ) -> Result<(event_store::Feed, i32), InferenceError> {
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
        let connection=sqlx::query_scalar("SELECT connection_id FROM public.calendar_feeds WHERE id=$1 AND connection_id=ANY($2) AND deleted_at IS NULL")
            .bind(id).bind(&ids).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
        Ok((feed, connection))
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
        let (_, connection) = self
            .writable_target(&mut savepoint, op, &args, true)
            .await?;
        let result = Box::pin(change::apply(
            &mut savepoint,
            key,
            connection,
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
        key: Option<&Encryption>,
    ) -> Result<(), InferenceError> {
        let (feed, _) = self.writable_target(tx, op, &args, false).await?;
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
            let actions = super::super::journal::event_actions(tx, event.id, key)
                .await
                .map_err(domain)?;
            // Timing is a snapshot at write time. It can expire while a Work
            // waits for a reply. Continue verifying every durable action field.
            let mut saved = result.clone();
            saved.as_object_mut().ok_or(InferenceError::Forbidden)?.remove("next_trigger_at");
            return actions
                .into_iter()
                .any(|action| json!(action) == saved)
                .then_some(())
                .ok_or(InferenceError::Forbidden);
        }
        if op == Change::Update
            && change::resolve_schedule(tx, self.agent, &mut args).await?
            && (args["process_definition_id"] != json!(event.process_definition_id)
                || event.process_definition_id.is_some() != event.process_scheduled_by_agent)
        {
            return Err(InferenceError::Forbidden);
        }
        let state = if op == Change::Delete {
            "deleted"
        } else {
            "updated"
        };
        let receipt = event_store::receipt(&feed, &event, state);
        let fresh =
            change::present(tx, feed.agent_id.ok_or(InferenceError::Forbidden)?, receipt).await?;
        for key in [
            "event_id",
            "calendar_id",
            "uid",
            "revision",
            "contact_id",
            "process_label",
            "process_code",
        ] {
            if fresh[key] != result[key] {
                return Err(InferenceError::Forbidden);
            }
        }
        Ok(())
    }
}
