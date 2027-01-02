//! OneBot directory and messaging use the same authenticated reverse socket.
use std::{collections::BTreeMap, time::Duration};

use caseless::Caseless;
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::{
    app::{
        connection::messenger_account::{MessengerValues, messenger_values_in, messenger_values_many_in},
        messenger::external_ingress::{self, Scope},
    },
    core::http::AppState,
};

mod archive;
pub(crate) use archive::{archive_identity, download};
mod messages;
mod transport;
use crate::core::crypto::Encryption;
pub(crate) use messages::{admitted_binding, proof, reply, reply_to_admitted};
use sqlx::{Postgres, Transaction};
pub(crate) use transport::reverse_socket;
type Tx<'a> = Transaction<'a, Postgres>;
use transport::Transport;

#[derive(Clone)]
struct Binding {
    scope: Scope,
    platform: String,
    user: String,
    token_digest: [u8; 32],
    fingerprint: [u8; 32],
}

async fn binding(state: &AppState, scope: Scope) -> Option<Binding> {
    if scope.protocol != "one_bot" {
        return None;
    }
    let key = state.encryption.as_deref()?;
    let mut db = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await
        .ok()?;
    let account = load(&mut db, key, scope).await?;
    db.commit().await.ok()?;
    Some(account)
}

async fn load(db: &mut Tx<'_>, key: &Encryption, scope: Scope) -> Option<Binding> {
    let config = external_ingress::lock_configuration(db, scope).await.ok()?;
    config["param_map"]["user_id"].as_str().filter(|value| !value.is_empty())?;
    let platform = config["settings"]["platform"].as_str()?;
    let values = messenger_values_in(
        db,
        scope.connection_id,
        scope.service_id,
        scope.agent_id,
        scope.protocol,
        &["user_id", "token"],
    )
    .await
    .ok()??;
    account_binding(scope, platform, &values, key)
}

fn account_binding(
    scope: Scope,
    platform: &str,
    values: &MessengerValues,
    key: &Encryption,
) -> Option<Binding> {
    let user = values.value("user_id", Some(key)).ok()??;
    let token = values.value("token", Some(key)).ok()??;
    if platform.is_empty() || user.is_empty() || token.is_empty() {
        return None;
    }
    Some(Binding {
        scope,
        platform: platform.to_owned(),
        user,
        token_digest: Sha256::digest(token.as_bytes()).into(),
        fingerprint: values.fingerprint(key).ok()?,
    })
}

pub(crate) struct SessionProof {
    account: Binding,
    socket: Transport,
}

impl SessionProof {
    pub(crate) async fn current(&self, tx: &mut Tx<'_>, key: &Encryption) -> bool {
        transport::current(tx, key, &self.account).await.is_some() && self.socket.active()
    }
}

type Directory = (String, String, Vec<(String, String)>);

pub(crate) async fn directory(
    state: &AppState,
    scope: Scope,
    query: Option<&str>,
) -> Option<Directory> {
    directory_with_proof(state, scope, query)
        .await
        .map(|(_, entries)| entries)
}

pub(crate) async fn directory_with_proof(
    state: &AppState,
    scope: Scope,
    query: Option<&str>,
) -> Option<(SessionProof, Directory)> {
    let account = binding(state, scope).await?;
    let transport = Transport::open(state, &account).await?;
    let users = async {
        let login = transport.call("get_login_info", None).await?;
        if identifier(&login["user_id"])? != account.user {
            return None;
        }
        let Some(query) = query else {
            return Some(Vec::new());
        };
        let mut users = Users::new(&account.user, query);
        users.extend(transport.call("get_friend_list", None).await?)?;
        let groups = transport.call("get_group_list", None).await?;
        for group in groups.as_array()? {
            if let Some(id) = identifier(&group["group_id"]) {
                users.extend(transport.call("get_group_member_list", Some(&id)).await?)?;
            }
        }
        Some(users.sorted())
    }
    .await?;
    let user = account.user.clone();
    let proof = SessionProof {
        account,
        socket: transport,
    };
    let mut tx = state.pool.begin().await.ok()?;
    if !proof.current(&mut tx, state.encryption.as_deref()?).await {
        return None;
    }
    tx.commit().await.ok()?;
    Some((proof, (user.clone(), user, users)))
}

fn identifier(value: &Value) -> Option<String> {
    match value {
        Value::String(id) if !id.trim().is_empty() => Some(id.trim().to_owned()),
        Value::Number(id) if id.is_i64() || id.is_u64() => Some(id.to_string()),
        _ => None,
    }
}

fn fold(value: &str) -> String {
    value.chars().default_case_fold().collect()
}

struct Users<'a> {
    bot: &'a str,
    needle: String,
    names: BTreeMap<String, String>,
}

impl<'a> Users<'a> {
    fn new(bot: &'a str, query: &str) -> Self {
        Self {
            bot,
            needle: fold(query.trim()),
            names: BTreeMap::new(),
        }
    }

    fn extend(&mut self, data: Value) -> Option<()> {
        for row in data.as_array()? {
            let Some(id) = identifier(&row["user_id"]).filter(|id| id != self.bot) else {
                continue;
            };
            let name = ["card", "remark", "nickname"]
                .into_iter()
                .find_map(|field| row[field].as_str().filter(|v| !v.is_empty()))
                .unwrap_or(&id)
                .trim();
            if self.needle.is_empty()
                || fold(&id).contains(&self.needle)
                || fold(name).contains(&self.needle)
            {
                let name = name.to_owned();
                self.names.insert(id, name);
            }
        }
        Some(())
    }

    fn sorted(self) -> Vec<(String, String)> {
        let mut rows: Vec<_> = self.names.into_iter().collect();
        rows.sort_by_cached_key(|(id, name)| {
            (fold(if name.is_empty() { id } else { name }), id.clone())
        });
        rows
    }
}

#[cfg(test)]
#[path = "tests/directory/mod.rs"]
mod tests;

impl crate::app::messenger::adapters::Session for SessionProof {
    fn current<'a>(&'a self, tx: &'a mut Tx<'_>, key: &'a Encryption) -> crate::core::events::Reply<'a, bool> {
        Box::pin(self.current(tx, key))
    }
}
