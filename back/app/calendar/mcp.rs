//! Calendar tools read the same local replica as the Calendar API. Every
//! invocation and receipt check selects an account from the admitted set.
use super::{event_read, event_store, feeds};
use crate::app::{
    agent::directory::active_team_agent_ids,
    harness::contracts::InferenceError,
    services::{
        calendar::{self, CalendarConnection, CalendarConnectionError, ManagementScope},
        native_capabilities::calendar as grants,
    },
};
use crate::core::{http::ApiError, params::crypto::Encryption};
use chrono::{DateTime, TimeDelta, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};

use grants::Operation;
pub(crate) mod change;
mod enabled;
mod shared;
mod slots;
type Tx<'a> = Transaction<'a, Postgres>;
pub(crate) const INCOMPLETE: &str = "Calendar freshness is insufficient; availability is unknown";
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Calendar selection or window.");
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
fn denied(err: CalendarConnectionError) -> InferenceError {
    match err {
        CalendarConnectionError::Database(_) => InferenceError::Storage,
        _ => InferenceError::Forbidden,
    }
}
fn domain(err: ApiError) -> InferenceError {
    if err.status().is_client_error() {
        INVALID
    } else {
        InferenceError::Storage
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Query {
    service_code: Option<String>,
    account_email: Option<String>,
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
    calendar_ids: Option<Vec<i32>>,
    calendar_id: Option<i32>,
    uid: Option<String>,
    recurrence_key: Option<String>,
    include_memory: Option<bool>,
    duration_minutes: Option<i64>,
    step_minutes: Option<i64>,
    limit: Option<i64>,
    timezone_name: Option<String>,
    workday_start: Option<String>,
    workday_end: Option<String>,
    include_weekends: bool,
}

pub(crate) fn schema(op: Operation) -> Value {
    let mut fields = json!({"service_code":{"type":["string","null"],"description":"Exact service_code from services_list."},
        "account_email":{"type":["string","null"],"description":"Exact address from services_list when the Service has several accounts."}});
    let mut required = vec![];
    if let Some(op) = op.change() {
        let mut shape = change::schema(op);
        for field in ["service_code", "account_email"] {
            shape["properties"][field] = fields[field].take();
        }
        return shape;
    }
    if op == Operation::Create {
        fields["process_code"] = json!({"type":["string","null"],"minLength":1,"maxLength":255});
        fields["calendar_id"] = json!({"type":"integer",
            "description":"Use the exact ID of a writable calendar from calendar_list for the intended account. Never guess an ID."});
        required.extend(["calendar_id", "summary", "start", "end"]);
        for field in [
            "summary",
            "start",
            "end",
            "description",
            "location",
            "timezone_name",
        ] {
            fields[field] = json!({"type":"string"});
        }
        for field in ["uid", "rrule", "contact_id"] {
            fields[field] = json!({"type":["string","null"]});
        }
        fields["reminder_minutes_before"] = json!({"type":["integer","null"]});
    } else if matches!(op, Operation::Detail | Operation::Actions) {
        fields["calendar_id"] = json!({"type":"integer"});
        fields["uid"] = json!({"type":"string"});
        required.extend(["calendar_id", "uid"]);
        if op == Operation::Detail {
            fields["recurrence_key"] = json!({"type":["string","null"]});
        }
    } else if op != Operation::List {
        for name in ["start", "end"] {
            fields[name] = json!({"type":"string","format":"date-time"});
            if op != Operation::Events {
                required.push(name);
            }
        }
        fields["calendar_ids"] = json!({"type":["array","null"],"items":{"type":"integer"}});
    }
    if op == Operation::Events {
        fields["include_memory"] = json!({"type":"boolean","default":true});
    }
    if op == Operation::Slots {
        fields["duration_minutes"] = json!({"type":"integer","minimum":5,"maximum":1440});
        required.push("duration_minutes");
        fields["step_minutes"] = json!({"type":["integer","null"],"minimum":1,"maximum":1440});
        fields["include_weekends"] = json!({"type":"boolean","default":false});
        fields["limit"] = json!({"type":"integer","default":10});
        for name in ["timezone_name", "workday_start", "workday_end"] {
            fields[name] = json!({"type":["string","null"]});
        }
    }
    json!({"type":"object","properties":fields,"required":required,"additionalProperties":false})
}

pub(crate) struct Permit {
    agent: i32,
    op: Operation,
    accounts: Vec<grants::Account>,
    delegated: Option<Vec<i32>>,
    memory: Option<(i32, i32)>,
}
impl Permit {
    pub(crate) async fn admit(
        tx: &mut Tx<'_>,
        agent: i32,
        op: Operation,
        chat: bool,
    ) -> Result<Self, InferenceError> {
        let accounts = grants::accounts(tx, agent, op, chat).await?;
        let mut delegated = Some(vec![agent]);
        if let Some(native) = accounts.iter().find(|a| a.native) {
            let config =
                calendar::resolve(tx, agent, Some(native.connection), Some(&native.code), true)
                    .await
                    .map_err(denied)?;
            delegated = match config.management_scope(tx).await.map_err(denied)? {
                Some(ManagementScope::All) => None,
                Some(ManagementScope::Team) => {
                    Some(active_team_agent_ids(tx, agent).await.map_err(storage)?)
                }
                Some(ManagementScope::Personal) => Some(vec![agent]),
                None => return Err(InferenceError::Forbidden),
            };
        }
        let memory = if matches!(op, Operation::List | Operation::Events) {
            crate::app::services::native_capabilities::memory_account(tx, agent).await?
        } else {
            None
        };
        Ok(Self {
            agent,
            op,
            accounts,
            delegated,
            memory,
        })
    }
    pub(crate) fn identity(&self) -> (i32, i32) {
        let first = &self.accounts[0];
        (first.service, first.connection)
    }
    pub(crate) fn signature(&self) -> Result<[u8; 32], InferenceError> {
        Ok(Sha256::digest(
            serde_json::to_vec(&(&self.accounts, &self.delegated, self.memory))
                .map_err(|_| InferenceError::Storage)?,
        )
        .into())
    }
    pub(crate) fn connections(&self) -> impl Iterator<Item = i32> + '_ {
        self.accounts.iter().map(|account| account.connection)
    }
    fn select(&self, query: &Query) -> Result<&grants::Account, InferenceError> {
        let mut eligible = self
            .accounts
            .iter()
            .filter(|a| match query.service_code.as_deref() {
                None => a.default_account && query.account_email.is_none(),
                Some(code) => {
                    a.code == code
                        && query.account_email.as_deref().is_none_or(|email| {
                            a.email.as_deref().is_some_and(|alias| {
                                alias.to_lowercase() == email.trim().to_lowercase()
                            })
                        })
                }
            });
        let account = eligible.next().ok_or(INVALID)?;
        if eligible.next().is_some() {
            return Err(INVALID);
        }
        Ok(account)
    }

    async fn connections_for(
        &self,
        tx: &mut Tx<'_>,
        account: &grants::Account,
    ) -> Result<Vec<i32>, InferenceError> {
        if !account.native {
            return Ok(vec![account.connection]);
        }
        feeds::delegated_connections(tx, account.connection, self.agent, self.delegated.as_deref())
            .await.map_err(storage)
    }

    async fn event_feed(
        &self, tx: &mut Tx<'_>, account: &grants::Account, ids: &[i32], id: i32, uid: &str,
    ) -> Result<event_store::Feed, InferenceError> {
        match event_store::delegated_feed(tx, ids, id, false).await.map_err(storage)? {
            Some(feed) => Ok(feed),
            None if account.native && self.op == Operation::Detail => {
                event_store::shared_feeds(tx, self.agent, Some(&[id]), Some(uid), false)
                    .await.map_err(storage)?.pop().ok_or(INVALID)
            }
            None => Err(INVALID),
        }
    }

    /// Rebind the account and resources without initializing feeds, expanding
    /// recurrences, or comparing a later calendar window to an earlier one.
    pub(crate) async fn authorize_observation(
        &self,
        tx: &mut Tx<'_>,
        args: Value,
        result: &Value,
        key: &Encryption,
    ) -> Result<(), InferenceError> {
        use std::collections::BTreeSet;
        let denied = InferenceError::Forbidden;
        let query: Query = serde_json::from_value(args).map_err(|_| denied)?;
        let account = self.select(&query).map_err(|_| denied)?;
        let ids = self.connections_for(tx, account).await?;
        if matches!(self.op, Operation::Detail | Operation::Actions) {
            let calendar = query.calendar_id.ok_or(denied)?;
            let uid = query.uid.as_deref().ok_or(denied)?;
            self.event_feed(tx, account, &ids, calendar, uid).await.map_err(|error| {
                if matches!(error, InferenceError::InvalidRequest(_)) { denied } else { error }
            })?;
            let actions = if self.op == Operation::Actions {
                Some(result.as_array().ok_or(denied)?.iter().map(|action|
                    serde_json::from_value::<uuid::Uuid>(action["id"].clone()).map_err(|_| denied)
                ).collect::<Result<Vec<_>, _>>()?)
            } else {
                None
            };
            let event = event_store::observed_event(tx, calendar, uid, actions.as_deref())
                .await.map_err(storage)?.ok_or(denied)?;
            let matches = if let Some(rows) = result.as_array() {
                rows.iter().all(|row| row["event_id"] == json!(event))
            } else {
                result["event_id"] == json!(event) && result["calendar_id"] == calendar && result["uid"] == uid
            };
            return matches.then_some(()).ok_or(denied);
        }
        let mut calendars = BTreeSet::new();
        let mut memories = BTreeSet::new();
        let rows: &[Value] = match self.op {
            Operation::List => result.as_array().ok_or(denied)?,
            Operation::Events => {
                for id in result["stale_calendar_ids"].as_array().into_iter().flatten() {
                    calendars.insert(i32::try_from(id.as_i64().ok_or(denied)?).map_err(|_| denied)?);
                }
                result["items"].as_array().ok_or(denied)?
            }
            Operation::Availability => result["conflicts"].as_array().ok_or(denied)?,
            Operation::Slots if result == INCOMPLETE => return Ok(()),
            Operation::Slots if result.is_array() => &[],
            _ => return Err(denied),
        };
        // A complete answer covered all explicitly requested feeds. An
        // incomplete window may legitimately contain unavailable selections.
        if self.op == Operation::Slots || result["complete"] == true {
            calendars.extend(query.calendar_ids.iter().flatten().copied());
        }
        for row in rows {
            if row["source_kind"] == "memory" {
                if self.memory.is_none() || !matches!(self.op, Operation::List | Operation::Events) {
                    return Err(denied);
                }
                if self.op == Operation::Events {
                    let uri = row["source_uri"].as_str().ok_or(denied)?;
                    let id = uri.strip_prefix("memory://").ok_or(denied)?;
                    memories.insert(uuid::Uuid::parse_str(id).map_err(|_| denied)?);
                }
            } else {
                let field = if self.op == Operation::List { "id" } else { "calendar_id" };
                calendars.insert(i32::try_from(row[field].as_i64().ok_or(denied)?).map_err(|_| denied)?);
            }
        }
        if self.op == Operation::List {
            for feed in feeds::scoped(tx, 0, true, None, None, None, Some(&ids)).await.map_err(storage)? {
                calendars.remove(&feed.id);
            }
        } else {
            for feed in event_store::delegated_feeds(tx, &ids, query.calendar_ids.as_deref()).await.map_err(storage)? {
                calendars.remove(&feed.id);
            }
        }
        if account.native && !calendars.is_empty() {
            let remaining = calendars.iter().copied().collect::<Vec<_>>();
            for feed in event_store::shared_feeds(tx, self.agent, Some(&remaining), None, false).await.map_err(storage)? {
                calendars.remove(&feed.id);
            }
        }
        if !calendars.is_empty()
            || !crate::app::memory::agenda_sources_visible(tx, key, self.agent, &memories)
                .await.map_err(storage)?
        {
            return Err(denied);
        }
        Ok(())
    }

    async fn list(
        &self,
        tx: &mut Tx<'_>,
        account: &grants::Account,
        ids: &[i32],
        key: &Encryption,
    ) -> Result<Value, InferenceError> {
        feeds::ensure_delegated(tx, ids, account.service, account.native, key).await.map_err(domain)?;
        let rows = feeds::scoped(tx, 0, true, None, None, None, Some(ids))
            .await
            .map_err(storage)?;
        let mut result = vec![];
        for feed in rows {
            let mut item = json!(feed.project(Some(key), true).map_err(domain)?);
            item["personal"] = json!(item["agent_id"] == self.agent && item["source_kind"] == "internal");
            item.as_object_mut()
                .ok_or(InferenceError::Storage)?
                .remove("connection_id");
            result.push(item);
        }
        if account.native {
            for feed in event_store::shared_feeds(tx, self.agent, None, None, false)
                .await
                .map_err(storage)?
            {
                result.push(json!({"id":feed.id,"label":feed.label,"personal":false,"shared":true,
                    "source_kind":feed.source_kind,"actions_enabled":false,"timezone":feed.timezone}));
            }
        }
        if self.memory.is_some() {
            result.push(json!({"id":null,"code":"memory","source_kind":"memory","label":"Memory","writable":false,"personal":false,
                "actions_enabled":false,"informational":true,"selection":"calendar_events(include_memory=True)"}));
        }
        Ok(Value::Array(result))
    }

    async fn creation(
        &self,
        tx: &mut Tx<'_>,
        mut args: Value,
    ) -> Result<(Vec<i32>, i32, super::event_commands::Create), InferenceError> {
        if self.op != Operation::Create {
            return Err(InferenceError::Forbidden);
        }
        let fields = args.as_object_mut().ok_or(INVALID)?;
        let allowed = schema(self.op);
        if fields
            .keys()
            .any(|key| allowed["properties"].get(key).is_none())
        {
            return Err(INVALID);
        }
        let mut selection = json!({});
        for name in ["service_code", "account_email", "calendar_id"] {
            if let Some(value) = fields.remove(name) {
                selection[name] = value;
            }
        }
        let query: Query = serde_json::from_value(selection).map_err(|_| INVALID)?;
        let account = self.select(&query)?;
        if let Some(zone) = fields.remove("timezone_name") {
            fields.insert("timezone".into(), zone);
        }
        let ids = if change::resolve_schedule(tx, self.agent, &mut args).await? {
            vec![account.connection]
        } else {
            self.connections_for(tx, account).await?
        };
        Ok((
            ids,
            query.calendar_id.ok_or(INVALID)?,
            serde_json::from_value(args).map_err(|_| INVALID)?,
        ))
    }

    pub(crate) async fn verify_write(
        &self,
        tx: &mut Tx<'_>,
        args: Value,
        result: &Value,
    ) -> Result<(), InferenceError> {
        if let Some(feed) = self.shared_target(tx, &args).await? {
            return self.verify_shared(tx, &feed, &args, result).await;
        }
        if let Some(change) = self.op.change() {
            return self.verify_enabled(tx, change, args, result).await;
        }
        let (ids, id, data) = self.creation(tx, args).await?;
        let feed = event_store::delegated_feed(tx, &ids, id, false)
            .await
            .map_err(storage)?
            .ok_or(InferenceError::Forbidden)?;
        let uid = result["uid"].as_str().ok_or(InferenceError::Forbidden)?;
        let event = event_store::by_uid(tx, id, uid)
            .await
            .map_err(domain)?
            .ok_or(InferenceError::Forbidden)?;
        if !feed.active
            || !feed.writable
            || event.deleted
            || event.process_definition_id != data.process_definition_id
            || (event.process_definition_id.is_some()
                && (!event.process_scheduled_by_agent
                    || self.agent != feed.agent_id.ok_or(InferenceError::Forbidden)?))
            || result["calendar_id"] != id
            || result["event_id"] != json!(event.id)
            || result["contact_id"] != json!(event.contact_id)
        {
            return Err(InferenceError::Forbidden);
        }
        Ok(())
    }

    pub(crate) async fn call(
        &self,
        tx: &mut Tx<'_>,
        args: Value,
        key: &Encryption,
        operation: uuid::Uuid,
    ) -> Result<Value, InferenceError> {
        if let Some(feed) = self.shared_target(tx, &args).await? {
            return self.write_shared(tx, &feed, args, key).await;
        }
        if let Some(change) = self.op.change() {
            return self.write_enabled(tx, change, args, key, operation).await;
        }
        if self.op == Operation::Create {
            use sqlx::Acquire;
            let (ids, id, data) = self.creation(tx, args).await?;
            let mut savepoint = tx.begin().await.map_err(storage)?;
            let receipt = Box::pin(super::event_commands::create_for_agent(
                &mut savepoint,
                &ids,
                id,
                key,
                data,
            ))
            .await
            .map_err(domain)?;
            let result = change::present(&mut savepoint, self.agent, receipt).await?;
            savepoint.commit().await.map_err(storage)?;
            return Ok(result);
        }
        let query: Query = serde_json::from_value(args).map_err(|_| INVALID)?;
        let account = self.select(&query)?;
        let config = calendar::resolve(
            tx,
            self.agent,
            Some(account.connection),
            Some(&account.code),
            false,
        )
        .await
        .map_err(denied)?;
        let ids = self.connections_for(tx, account).await?;
        if self.op == Operation::List {
            return self.list(tx, account, &ids, key).await;
        }
        if matches!(self.op, Operation::Detail | Operation::Actions) {
            let id = query.calendar_id.ok_or(INVALID)?;
            let uid = query.uid.as_deref().ok_or(INVALID)?;
            let feed = self.event_feed(tx, account, &ids, id, uid).await?;
            let row = event_store::by_uid(tx, id, uid)
                .await
                .map_err(domain)?
                .ok_or(INVALID)?;
            if self.op == Operation::Actions {
                if row.deleted {
                    return Err(INVALID);
                }
                let actions = super::journal::event_actions(tx, row.id, Some(key))
                    .await
                    .map_err(domain)?;
                return Ok(json!(actions));
            }
            let mut item =
                event_read::detail_value(tx, &feed, &row, query.recurrence_key.as_deref(), key)
                    .await
                    .map_err(domain)?;
            item.as_object_mut()
                .ok_or(InferenceError::Storage)?
                .remove("process_definition_id");
            return Ok(item);
        }
        if self.op != Operation::Events && (query.start.is_none() || query.end.is_none()) {
            return Err(INVALID);
        }
        let now = Utc::now();
        let start = query.start.unwrap_or(now);
        let end = query.end.unwrap_or(now + TimeDelta::days(30));
        if !(1..=9999).contains(&chrono::Datelike::year(&start))
            || !(1..=9999).contains(&chrono::Datelike::year(&end))
        {
            return Err(INVALID);
        }
        let requested = query.calendar_ids.as_deref();
        let mut feeds = event_store::delegated_feeds(tx, &ids, requested)
            .await
            .map_err(storage)?;
        if account.native {
            feeds.extend(
                event_store::shared_feeds(tx, self.agent, requested, None, false)
                    .await
                    .map_err(storage)?,
            );
        }
        let mut window = event_read::window(tx, key, &feeds, start, end, requested)
            .await
            .map_err(domain)?;
        if self.op == Operation::Events {
            if query.include_memory.unwrap_or(true) && self.memory.is_some() {
                let (memories, complete) =
                    crate::app::memory::agenda(tx, key, self.agent, start, end)
                        .await
                        .map_err(storage)?;
                window.complete &= complete;
                window.items.extend(memories);
                window.items.sort_by_cached_key(|event| {
                    (
                        event["start"]
                            .as_str()
                            .and_then(|s| s.parse::<DateTime<Utc>>().ok()),
                        event["source_kind"].as_str().unwrap_or_default().to_owned(),
                        event["uid"].as_str().unwrap_or_default().to_owned(),
                    )
                });
                window.total = window.items.len();
            }
            return Ok(json!(window));
        }
        let complete = !feeds.is_empty() && window.complete
            && !event_store::has_unsent(tx, &feeds).await.map_err(storage)?;
        window.items.retain(|row| {
            row["transparent"] != true
                && !row["status"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("CANCELLED"))
        });
        if self.op == Operation::Availability {
            return Ok(
                json!({"start":start,"end":end,"available":complete.then_some(window.items.is_empty()),
                "complete":complete,"conflicts":window.items}),
            );
        }
        if !complete {
            return Err(InferenceError::Unavailable(INCOMPLETE));
        }
        slots::find(tx, &config, &query, start, end, &window.items).await
    }
}

#[cfg(test)]
pub(crate) mod tests;
