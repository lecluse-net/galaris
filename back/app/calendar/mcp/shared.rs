//! Personal agendas can delegate appointment edits, never agent actions.
use super::super::event_commands;
use super::*;
use sqlx::Acquire;

impl Permit {
    pub(super) async fn shared_target(
        &self,
        tx: &mut Tx<'_>,
        args: &Value,
    ) -> Result<Option<event_store::Feed>, InferenceError> {
        if !matches!(
            self.op,
            Operation::Create | Operation::Update | Operation::Delete
        ) {
            return Ok(None);
        }
        let query: Query = serde_json::from_value(json!({"calendar_id":args["calendar_id"],
            "service_code":args["service_code"],"account_email":args["account_email"]}))
        .map_err(|_| INVALID)?;
        if !self.select(&query)?.native {
            return Ok(None);
        }
        let id = query.calendar_id.ok_or(INVALID)?;
        let uid = if self.op == Operation::Create || args["scope"] == "following" {
            None
        } else {
            args["uid"].as_str()
        };
        let Some(feed) = event_store::shared_feeds(tx, self.agent, Some(&[id]), uid, true)
            .await
            .map_err(storage)?
            .pop()
        else {
            return Ok(None);
        };
        if !feed.writable
            || !args["process_code"].is_null()
            || !args["process_definition_id"].is_null()
            || !args["contact_id"].is_null()
            || args["clear_process"] == true
            || args["clear_contact"] == true
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(Some(feed))
    }

    pub(super) async fn write_shared(
        &self,
        tx: &mut Tx<'_>,
        feed: &event_store::Feed,
        mut args: Value,
        key: &Encryption,
    ) -> Result<Value, InferenceError> {
        let fields = args.as_object_mut().ok_or(INVALID)?;
        let schema = schema(self.op);
        if fields.keys().any(|k| schema["properties"].get(k).is_none()) {
            return Err(INVALID);
        }
        for name in [
            "calendar_id",
            "service_code",
            "account_email",
            "process_code",
            "clear_process",
            "clear_contact",
            "contact_id",
        ] {
            fields.remove(name);
        }
        if let Some(zone) = fields.remove("timezone_name") {
            fields.insert("timezone".into(), zone);
        }
        let mut sp = tx.begin().await.map_err(storage)?;
        let receipt = if self.op == Operation::Create {
            let data = serde_json::from_value(args).map_err(|_| INVALID)?;
            event_commands::create_in(&mut sp, feed, key, data, None)
                .await
                .map_err(domain)?
                .0
        } else {
            let uid = fields.remove("uid").ok_or(INVALID)?;
            let event = event_store::by_uid(&mut sp, feed.id, uid.as_str().ok_or(INVALID)?)
                .await
                .map_err(domain)?
                .ok_or(INVALID)?;
            if self.op == Operation::Update {
                let data = serde_json::from_value(args).map_err(|_| INVALID)?;
                event_commands::update_in(&mut sp, feed, event.id, data, key, None)
                    .await
                    .map_err(domain)?
                    .0
            } else {
                let data = serde_json::from_value(args).map_err(|_| INVALID)?;
                event_commands::delete_in(&mut sp, feed, event.id, data, key, None)
                    .await
                    .map_err(domain)?
            }
        };
        let result = change::present(&mut sp, self.agent, receipt).await?;
        sp.commit().await.map_err(storage)?;
        Ok(result)
    }

    pub(super) async fn verify_shared(
        &self,
        tx: &mut Tx<'_>,
        feed: &event_store::Feed,
        args: &Value,
        result: &Value,
    ) -> Result<(), InferenceError> {
        let event = event_store::by_uid(tx, feed.id, result["uid"].as_str().ok_or(INVALID)?)
            .await
            .map_err(domain)?
            .ok_or(INVALID)?;
        if event.conflict
            || (event.deleted && self.op != Operation::Delete)
            || (self.op != Operation::Create
                && args["scope"] != "following"
                && args["uid"] != result["uid"])
            || result["calendar_id"] != feed.id
            || result["event_id"] != json!(event.id)
            || result["revision"] != event.revision
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(())
    }
}
