//! One Matrix /sync stream feeds the inbox and the call transport. The opaque
//! cursor commits with the journal, never while a remote request is pending.
use super::directory;
use crate::{
    app::{
        conversation::external_text_admission::{Admission, admit_observed_text},
        messenger::{
            external_ingress::{IngressError, Scope, input, matrix as journal, push},
            remote::{Account, json_response, response_json},
        },
    },
    core::http::AppState,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use tokio::sync::mpsc;
use url::Url;

mod message;
#[cfg(test)]
#[path = "tests/incoming/mod.rs"]
mod tests;

#[derive(Debug)]
pub(crate) enum Error {
    Invalid,
    Remote,
    Revoked,
    Journal,
}
impl From<sqlx::Error> for Error {
    fn from(_: sqlx::Error) -> Self {
        Self::Journal
    }
}
impl From<IngressError> for Error {
    fn from(_: IngressError) -> Self {
        Self::Journal
    }
}

struct Verified {
    account: Arc<Account>,
    me: String,
    token: String,
    binding: String,
}
type Signal = (String, Value);
struct Bus {
    listeners: Vec<mpsc::Sender<Signal>>,
    active: Weak<Verified>,
    recent: HashSet<String>,
}
static BUS: LazyLock<Mutex<HashMap<i32, Bus>>> = LazyLock::new(Default::default);

fn with_bus<T>(connection: i32, f: impl FnOnce(&mut Bus) -> T) -> T {
    let mut buses = BUS.lock().unwrap_or_else(|e| e.into_inner());
    buses.retain(|_, bus| {
        bus.listeners.retain(|listener| !listener.is_closed());
        bus.active.strong_count() > 0 || !bus.listeners.is_empty()
    });
    f(buses.entry(connection).or_insert_with(|| Bus {
        listeners: Vec::new(),
        active: Weak::new(),
        recent: HashSet::new(),
    }))
}

pub(crate) fn subscribe(connection: i32) -> mpsc::Receiver<Signal> {
    let (listener, events) = mpsc::channel(512);
    with_bus(connection, |bus| bus.listeners.push(listener));
    events
}

// Reuse the live password login for calls on this exact device. Retain no
// credentials in the event bus after cancellation or account replacement.
pub(super) fn active_identity(connection: i32, account: &Account) -> Option<(String, String)> {
    with_bus(connection, |bus| {
        let live = bus.active.upgrade()?;
        account
            .same_binding(&live.account)
            .then(|| (live.me.clone(), live.token.clone()))
    })
}

async fn publish(connection: i32, verified: &Arc<Verified>, mut signals: Vec<Signal>) {
    if signals.is_empty() {
        return;
    }
    let listeners = with_bus(connection, |bus| {
        if !bus.active.ptr_eq(&Arc::downgrade(verified)) {
            return Vec::new();
        }
        let mut batch = HashSet::new();
        signals.retain(|(_, event)| {
            event["event_id"]
                .as_str()
                .is_some_and(|id| batch.insert(id.to_owned()) && !bus.recent.contains(id))
        });
        bus.recent = batch;
        bus.listeners.clone()
    });
    // The queue size controls memory, not which signals survive a busy sync.
    // No DB transaction or registry lock is held while a peer catches up.
    for signal in signals {
        for listener in &listeners {
            let _ = listener.send(signal.clone()).await;
        }
    }
}

pub(crate) fn account_binding(base: &str, me: &str) -> String {
    hex::encode(Sha256::digest(format!("{base}\0{me}")))
}

fn key(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= 512 && !value.chars().any(char::is_control)
}
pub(super) fn ids(raw: Option<String>) -> HashSet<String> {
    raw.unwrap_or_default()
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
fn direct(value: &Value) -> HashSet<String> {
    value
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| key(s))
        .map(str::to_owned)
        .collect()
}

#[derive(Default)]
struct Policy {
    direct: HashSet<String>,
    users: HashSet<String>,
    rooms: HashSet<String>,
    mention: bool,
    join: bool,
}
impl Policy {
    fn new(account: &Account, rooms: HashSet<String>) -> Result<Self, Error> {
        let flag = |name| match account
            .value(name)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "1" | "true" | "on" | "yes" | "y" | "t" => Ok(true),
            "" | "0" | "false" | "off" | "no" | "n" | "f" => Ok(false),
            _ => Err(Error::Invalid),
        };
        Ok(Self {
            direct: rooms,
            users: ids(account.value("allowed_user_ids")),
            rooms: ids(account.value("allowed_room_ids")),
            mention: flag("require_group_mention")?,
            join: flag("auto_join_invites")?,
        })
    }
    fn allowed(&self, room: &str, sender: &str) -> bool {
        key(room)
            && key(sender)
            && (self.rooms.is_empty() || self.rooms.contains(room))
            && (self.users.is_empty() || self.users.contains(sender))
    }
    fn invitation(&self, room: &str, info: &Value, me: &str) -> Option<bool> {
        if !self.join || (self.users.is_empty() && self.rooms.is_empty()) {
            return None;
        }
        let events = info["invite_state"]["events"].as_array()?;
        if events.iter().any(|e| e["type"] == "m.room.encryption") {
            return None;
        }
        let event = events.iter().find(|e| {
            e["type"] == "m.room.member"
                && e["state_key"] == me
                && e["content"]["membership"] == "invite"
        })?;
        self.allowed(room, event["sender"].as_str()?)
            .then_some(event["content"]["is_direct"] == true)
    }
}

pub(super) fn endpoint(account: &Account, path: &[&str]) -> Result<Url, Error> {
    let mut url =
        Url::parse(&format!("{}/_matrix/client/v3", account.base)).map_err(|_| Error::Invalid)?;
    if path.iter().any(|s| matches!(*s, "." | "..")) {
        return Err(Error::Invalid);
    }
    url.path_segments_mut()
        .map_err(|_| Error::Invalid)?
        .extend(path);
    Ok(url)
}

async fn check(
    state: &AppState,
    account: &Account,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, Error> {
    let mut db = state.pool.begin().await?;
    if !account.current(&mut db).await {
        return Err(Error::Revoked);
    }
    Ok(db)
}

async fn changes(
    state: &AppState,
    verified: &Verified,
    policy: &mut Policy,
    data: &Value,
) -> Result<bool, Error> {
    let mut joined = false;
    for event in data["account_data"]["events"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if event["type"] == "m.direct" {
            policy.direct = direct(&event["content"]);
        }
    }
    for (room, info) in data["rooms"]["invite"].as_object().into_iter().flatten() {
        let Some(dm) = policy.invitation(room, info, &verified.me) else {
            continue;
        };
        let account = &verified.account;
        check(state, account).await?.commit().await?;
        let reply = json_response(
            account
                .client
                .post(endpoint(account, &["join", room])?)
                .bearer_auth(&verified.token)
                .json(&json!({})),
        )
        .await
        .ok_or(Error::Remote)?;
        if reply["room_id"] != room.as_str() {
            return Err(Error::Remote);
        }
        if dm {
            policy.direct.insert(room.clone());
        }
        joined = true;
    }
    Ok(joined)
}

async fn listen(state: &AppState, scope: Scope, account: Arc<Account>) -> Result<(), Error> {
    let started = chrono::Utc::now().timestamp_millis();
    let (configured, token) = directory::credentials(&account)
        .await
        .ok_or(Error::Remote)?;
    let who = json_response(
        account
            .client
            .get(endpoint(&account, &["account", "whoami"])?)
            .bearer_auth(&token),
    )
    .await
    .ok_or(Error::Remote)?;
    let me = who["user_id"]
        .as_str()
        .filter(|v| key(v) && v.starts_with('@'))
        .ok_or(Error::Invalid)?;
    if configured.starts_with('@') && configured != me {
        return Err(Error::Revoked);
    }
    let request = account
        .client
        .get(endpoint(
            &account,
            &["user", me, "account_data", "m.direct"],
        )?)
        .bearer_auth(&token);
    let mapping = crate::core::http::control_request(request, 20)
        .send()
        .await
        .map_err(|_| Error::Remote)?;
    let direct = if mapping.status() == reqwest::StatusCode::NOT_FOUND {
        HashSet::new()
    } else {
        direct(&response_json(mapping).await.ok_or(Error::Remote)?)
    };
    let mut policy = Policy::new(&account, direct)?;
    let binding = account_binding(&account.base, me);
    let mut db = check(state, &account).await?;
    let timeout =
        crate::core::params::stored_value_in(&mut *db, "MESSENGER_MATRIX_SYNC_TIMEOUT_MS")
            .await?
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(30_000);
    let mut since = journal::cursor(&mut db, scope, &binding).await?;
    db.commit().await?;
    let session = Arc::new(Verified {
        account,
        me: me.to_owned(),
        token,
        binding,
    });
    with_bus(scope.connection_id, |bus| {
        bus.active = Arc::downgrade(&session)
    });
    loop {
        let account = &session.account;
        check(state, account).await?.commit().await?;
        let mut url = endpoint(account, &["sync"])?;
        let wait = if since.is_none() { 0 } else { timeout };
        url.query_pairs_mut()
            .append_pair("timeout", &wait.to_string());
        if let Some(cursor) = &since {
            url.query_pairs_mut().append_pair("since", cursor);
        }
        let request = account.client.get(url).bearer_auth(&session.token);
        let data = json_response(crate::core::http::control_request_after(
            request, 20, Duration::from_millis(wait.into()),
        ))
        .await
        .ok_or(Error::Remote)?;
        let next = data["next_batch"]
            .as_str()
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or(Error::Invalid)?;
        let mut received = changes(state, &session, &mut policy, &data).await?;
        let mut db = check(state, account).await?;
        if journal::cursor(&mut db, scope, &session.binding).await? != since {
            return Err(Error::Revoked);
        }
        let mut signals = Vec::new();
        for (room, info) in data["rooms"]["join"].as_object().into_iter().flatten() {
            for event in info["timeline"]["events"].as_array().into_iter().flatten() {
                if event["type"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("m.call."))
                    && (event["type"] != "m.call.invite"
                        || super::voice::valid(event, me, chrono::Utc::now().timestamp_millis()))
                    && event["event_id"].as_str().is_some_and(key)
                    && event["sender"]
                        .as_str()
                        .is_some_and(|sender| policy.allowed(room, sender))
                {
                    signals.push((room.clone(), event.clone()));
                    received = true;
                }
                let Some((observation, media, size)) = message::observe(&policy, me, room, event)
                else {
                    continue;
                };
                // The first /sync contains room history. Once a cursor exists
                // an event belongs to the live backlog regardless of its age.
                let imported = since.is_none() && observation.observed_at.timestamp_millis() < started;
                let id = push::record_locked_media(&mut db, scope, observation, media, size).await?;
                if imported {
                    let input = input::lock_input(&mut db, scope, id).await?;
                    input::archive_import(&mut db, scope, &input).await?;
                    received = true;
                    continue;
                }
                if matches!(
                    Box::pin(admit_observed_text(&mut db, scope, id)).await?,
                    Admission::Unavailable
                ) {
                    let live = input::lock_input(&mut db, scope, id).await?;
                    if !matches!(
                        live.status(),
                        input::InputStatus::DreamOnly | input::InputStatus::Admitted
                    ) {
                        // Preserve already linked inputs, replay the cursor after
                        // the outstanding room has released its collecting turn.
                        db.commit().await?;
                        return Err(Error::Journal);
                    }
                }
                received = true;
            }
        }
        journal::acknowledge(
            &mut db,
            scope,
            &session.binding,
            since.as_deref(),
            next,
            received,
        )
        .await?;
        db.commit().await?;
        publish(scope.connection_id, &session, signals).await;
        since = Some(next.to_owned());
        if !received && wait == 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

pub(crate) async fn receive_connection(state: &AppState, scope: Scope) -> Result<(), Error> {
    if scope.protocol != "matrix" {
        return Err(Error::Invalid);
    }
    let account = Arc::new(Account::load(state, scope).await.ok_or(Error::Revoked)?);
    let result = tokio::select! {
        _=state.shutdown.cancelled()=>return Ok(()),
        result=listen(state,scope,account.clone())=>result,
    };
    if result.is_err()
        && let Ok(mut db) = check(state, &account).await
    {
        journal::failed(&mut db, scope).await?;
        db.commit().await?;
    }
    result
}
