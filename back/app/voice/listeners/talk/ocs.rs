//! Talk uses a dedicated HTTP session per call, including cleanup.
use crate::app::messenger::remote::Account;
use reqwest::Method;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Duration;
use crate::bridge::nextcloud::talk::segment;

mod transport;
use transport::Ocs;
#[cfg(test)]
#[path = "../../tests/listeners/talk/ocs/mod.rs"]
mod tests;

pub(super) struct Ring {
    pub room: String,
    pub remote: String,
    pub external: String,
    pub local: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Incoming,
    Outgoing,
}

pub(super) struct Joined {
    entry_attempted: bool,
    direction: Direction,
    pub settings: Value,
    pub session: String,
    pub user: String,
    room: String,
    remote: String,
    api: Ocs,
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

pub(super) fn token(room: &str) -> bool {
    crate::bridge::nextcloud::talk::valid_token(room)
}

fn audio(room: &Value) -> bool {
    room["permissions"].is_null()
        || number(&room["permissions"]).is_some_and(|p| p == 0 || p & 16 != 0)
}

fn user<'a>(room: &'a Value, login: &'a str) -> Result<&'a str, ()> {
    let actor = room["actorId"].as_str().unwrap_or(login);
    if actor.trim().is_empty() || (!room["actorType"].is_null() && room["actorType"] != "users") {
        return Err(());
    }
    Ok(actor)
}

// Never select the first of several callers, even when only one is a known contact.
fn peer<'a>(participants: &'a Value, local: &str) -> Result<&'a Value, ()> {
    let mut other = None;
    for row in participants.as_array().ok_or(())? {
        if row["actorType"] == "bots" {
            continue;
        }
        let id = actor(row)?;
        if id != local && other.replace(row).is_some() {
            return Err(());
        }
    }
    other.ok_or(())
}

fn actor(row: &Value) -> Result<&str, ()> {
    let id = row["actorId"]
        .as_str()
        .or_else(|| row["userId"].as_str())
        .ok_or(())?;
    if id.trim().is_empty() || (!row["actorType"].is_null() && row["actorType"] != "users") {
        return Err(());
    }
    Ok(id)
}

async fn detect(api: &Ocs, room: &Value) -> Result<Ring, ()> {
    let key = room["token"].as_str().filter(|s| token(s)).ok_or(())?;
    let local = user(room, &api.login)?;
    let participants = api.call(Method::GET, key).await?;
    let other = peer(&participants, local)?;
    let remote = actor(other)?;
    let stamp = number(&room["callStartTime"])
        .filter(|v| *v > 0)
        .map(|v| v.to_string())
        .or_else(|| {
            other["sessionId"]
                .as_str()
                .filter(|s| !s.is_empty() && *s != "0")
                .map(String::from)
        })
        .ok_or(())?;
    // Only the stable fingerprint can reach the durable call record.
    let external = hex::encode(Sha256::digest(
        serde_json::to_vec(&(key, remote, stamp)).map_err(|_| ())?,
    ));
    Ok(Ring {
        room: key.into(),
        remote: remote.into(),
        external,
        local: local.into(),
    })
}

pub(super) async fn ringing(account: &Account) -> Result<Vec<Ring>, ()> {
    poll(&Ocs::new(account)?).await
}

async fn poll(api: &Ocs) -> Result<Vec<Ring>, ()> {
    let rooms = api.get("v4/room").await?;
    let mut rings = vec![];
    for room in rooms
        .as_array()
        .ok_or(())?
        .iter()
        .filter(|room| room["hasCall"] == true && audio(room))
    {
        if let Ok(ring) = detect(api, room).await {
            rings.push(ring);
        }
    }
    Ok(rings)
}

pub(super) async fn join(
    account: &Account,
    room: &str,
    remote: &str,
    direction: Direction,
    timeout: Duration,
    cancelled: impl Future<Output = ()>,
) -> Result<Option<Joined>, ()> {
    open_until(Ocs::new(account)?, room, remote, direction, timeout, cancelled).await
}

#[cfg(test)]
async fn open(api: Ocs, room: &str, remote: &str, direction: Direction) -> Result<Joined, ()> {
    open_until(api, room, remote, direction, Duration::ZERO, std::future::pending())
        .await?
        .ok_or(())
}

async fn open_until(
    mut api: Ocs,
    room: &str,
    remote: &str,
    direction: Direction,
    timeout: Duration,
    cancelled: impl Future<Output = ()>,
) -> Result<Option<Joined>, ()> {
    if !token(room) || remote.trim().is_empty() {
        return Err(());
    }
    let mut active = false;
    let result = tokio::select! {
        biased;
        _ = cancelled => None,
        result = async {
        api.login_web().await;
        if direction == Direction::Outgoing {
            outgoing_room(&api, room, remote).await?;
        }
        let participant = api.active(room, &mut active).await?;
        let session = participant["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty() && *s != "0")
            .ok_or(())?
            .to_owned();
        let data = api.get(&format!("v4/room/{}", segment(room))).await?;
        if data["token"] != room
            || data["hasCall"].as_bool().is_some_and(|active| active != (direction == Direction::Incoming))
            || !audio(&data)
            || !audio(&participant)
        {
            return Err(());
        }
        let local = user(&data, &api.login)?.to_owned();
        if user(&participant, &local)? != local {
            return Err(());
        }
        match direction {
            Direction::Incoming => check(&api, room, &local, remote).await?,
            Direction::Outgoing => {
                attendee(&api, room, &local, remote).await?;
            }
        }
        let settings = api
            .get(&format!("v3/signaling/settings?token={}", segment(room)))
            .await?;
        if !settings.is_object() {
            return Err(());
        }
        Ok((settings, session, local))
        } => Some(result),
    };
    let Some(Ok((settings, session, user))) = result else {
        // Only a successful activation authorizes us to close the session.
        if active {
            cleanup(api, room.to_owned(), false, timeout);
        }
        return if result.is_none() { Ok(None) } else { Err(()) };
    };
    Ok(Some(Joined {
        entry_attempted: false,
        direction,
        settings,
        session,
        user,
        room: room.into(),
        remote: remote.into(),
        api,
    }))
}

async fn check(api: &Ocs, room: &str, local: &str, remote: &str) -> Result<(), ()> {
    let participants = api.call(Method::GET, room).await?;
    (actor(peer(&participants, local)?)? == remote)
        .then_some(())
        .ok_or(())
}

pub(super) async fn ping(joined: &Joined) -> Result<(), ()> {
    check(&joined.api, &joined.room, &joined.user, &joined.remote).await
}

pub(super) async fn enter(joined: &mut Joined) -> Result<(), ()> {
    match joined.direction {
        Direction::Incoming => ping(joined).await?,
        Direction::Outgoing => {
            let local = outgoing_room(&joined.api, &joined.room, &joined.remote).await?;
            if local != joined.user {
                return Err(());
            }
        }
    }
    if joined.entry_attempted {
        return Err(());
    }
    joined.entry_attempted = true;
    joined
        .api
        .enter(&joined.room, joined.direction == Direction::Outgoing)
        .await
}

pub(super) fn leave(joined: Joined, timeout: Duration) -> tokio::task::JoinHandle<()> {
    cleanup(joined.api, joined.room, joined.entry_attempted, timeout)
}

fn cleanup(api: Ocs, room: String, entered: bool, timeout: Duration) -> tokio::task::JoinHandle<()> {
    super::finalize(timeout, async move {
        // Use only this call's HTTP session. A stalled call DELETE must not
        // prevent the active participant from being released.
        let drop_call = async {
            if entered {
                let _ = api.call(Method::DELETE, &room).await;
            }
        };
        let (_, _) = tokio::join!(drop_call, api.deactivate(&room));
    })
}

async fn outgoing_room(api: &Ocs, room: &str, remote: &str) -> Result<String, ()> {
    let data = api.get(&format!("v4/room/{}", segment(room))).await?;
    if data["token"] != room || data["hasCall"] == true || !audio(&data) {
        return Err(());
    }
    let local = user(&data, &api.login)?;
    attendee(api, room, local, remote).await?;
    Ok(local.to_owned())
}

async fn attendee(api: &Ocs, room: &str, local: &str, remote: &str) -> Result<u64, ()> {
    let members = api
        .get(&format!("v4/room/{}/participants", segment(room)))
        .await?;
    let other = peer(&members, local)?;
    if actor(other)? != remote {
        return Err(());
    }
    ["attendeeId", "attendee_id", "participantId", "id"]
        .into_iter()
        .find_map(|field| number(&other[field]))
        .filter(|id| *id > 0)
        .ok_or(())
}

/// Refresh both the room membership and the media participants before each
/// notification. Never ring an attendee after a participant change.
async fn notify_if_waiting(joined: &Joined) -> Result<bool, ()> {
    if joined.direction != Direction::Outgoing {
        return Err(());
    }
    let id = attendee(&joined.api, &joined.room, &joined.user, &joined.remote).await?;
    let active = joined.api.call(Method::GET, &joined.room).await?;
    let mut present = false;
    for member in active.as_array().ok_or(())? {
        let who = actor(member)?;
        if who == joined.remote {
            present = true
        } else if who != joined.user {
            return Err(());
        }
    }
    if !present {
        joined.api.ring(&joined.room, id).await?;
    }
    Ok(!present)
}

pub(super) async fn notify_until_answer(joined: &Joined) -> Result<(), ()> {
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(8)).await;
        }
        if !notify_if_waiting(joined).await? {
            break;
        }
    }
    Ok(())
}
