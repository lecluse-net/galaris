//! Reading a managed agent mailbox requires the live agent management grant.
//! Connection administration for other humans never confers mailbox access.
use crate::core::authorize::ActorGrants as _;
use super::*;
use crate::app::connection::{
    resources::{Reader, has_mail_share, require},
    runtime,
};
use sqlx::{Postgres, Transaction};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Owner {
    User(i32),
    Agent(i32),
}

impl Owner {
    pub(super) fn full(self, viewer: i32) -> bool {
        matches!(self, Self::Agent(_)) || self == Self::User(viewer)
    }
}

pub(super) async fn load(
    db: &mut PgConnection,
    state: &AppState,
    id: i32,
) -> Result<(Account, i32), ApiError> {
    let (service, user, protocol, values) = runtime::personal_mail_account(db, id)
        .await?
        .ok_or_else(unavailable)?;
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let account = Account::configured(service, &protocol, &values, key).ok_or_else(unavailable)?;
    Ok((account, user))
}

/// Scope extensions are valid only while this transaction pins the actor
/// and grants. Reopen it after provider I/O before exposing a result.
pub(super) struct Access<'a> {
    pub(super) tx: Transaction<'static, Postgres>,
    state: &'a AppState,
    actor: &'a Actor,
    headers: &'a HeaderMap,
    global: bool,
    write: bool,
}

impl<'a> Access<'a> {
    pub(super) async fn lock(
        state: &'a AppState,
        actor: &'a Actor,
        headers: &'a HeaderMap,
        write: bool,
    ) -> Result<Self, ApiError> {
        let mut tx = state.pool.begin().await?;
        let rights: &[&str] = if write { &["MAIL_EDIT"] } else { &["MAIL_ACCESS", "MAIL_EDIT"] };
        let grants = actor.lock_grants(&mut tx, headers, rights, &["AGENT_MANAGE_ALL"]).await?;
        Ok(Self { tx, state, actor, headers, global: grants.contains("AGENT_MANAGE_ALL"), write })
    }

    pub(super) async fn mailbox(&mut self, id: i32) -> Result<(Account, Owner), ApiError> {
        let agent = runtime::active_mail_agent(&mut self.tx, id)
            .await?
            .ok_or_else(unavailable)?;
        let Some(agent) = agent else {
            let (account, owner) = load(&mut self.tx, self.state, id).await?;
            return Ok((account, Owner::User(owner)));
        };
        let saved = runtime::managed_mail_account(
            &mut self.tx, id, self.actor, self.global, self.headers,
        ).await?.ok_or_else(unavailable)?;
        if saved.agent_id != agent {
            return Err(unavailable());
        }
        let key = self.state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        Ok((
            Account::from_saved(&saved, key).ok_or_else(unavailable)?,
            Owner::Agent(agent),
        ))
    }

    pub(super) async fn selected(&mut self, id: i32) -> Result<(Account, Owner), ApiError> {
        let (account, owner) = self.mailbox(id).await?;
        let user = self.actor.user.id;
        if !owner.full(user) && !has_mail_share(&mut self.tx, id, user, self.write).await? {
            return Err(unavailable());
        }
        Ok((account, owner))
    }

    pub(super) async fn authorize_target(
        &mut self, id: i32, owner: Owner, keys: &[(&str, String)],
    ) -> Result<(), ApiError> {
        if matches!(owner, Owner::Agent(_)) {
            // mailbox() locks the manager and exact account on each side of remote I/O.
            return Ok(());
        }
        require(&mut self.tx, Reader::User(self.actor.user.id), id, keys, self.write).await
    }

    pub(super) async fn recheck(
        &mut self, id: i32, account: &Account, owner: Owner, keys: &[(&str, String)],
    ) -> Result<(), ApiError> {
        self.authorize_target(id, owner, keys).await?;
        let current = self.mailbox(id).await?;
        if &current.0 != account || current.1 != owner {
            return Err(unavailable());
        }
        Ok(())
    }

    /// Use the original transaction for exact grants. Only inherited access
    /// needs a provider round trip to discover the hierarchy delimiter.
    pub(super) async fn read_keys(
        mut self, id: i32, account: &Account, owner: Owner, name: &str, reference: Option<&str>,
    ) -> Result<Vec<(&'static str, String)>, ApiError> {
        let mut keys = vec![("mail_folder", name.to_owned())];
        if let Some(reference) = reference {
            keys.push(("mail_message", reference.to_owned()));
        }
        match self.authorize_target(id, owner, &keys).await {
            Ok(()) => self.tx.commit().await?,
            Err(e) if e.status() == StatusCode::NOT_FOUND && !owner.full(self.actor.user.id) => {
                self.tx.commit().await?;
                let folders = account.folders().await?;
                let folder = folders
                    .iter()
                    .find(|f| f.name == name && f.selectable)
                    .ok_or_else(unavailable)?;
                keys.extend(ancestors(name, folder.delimiter.as_deref()).into_iter().skip(1));
                let mut scope = Self::lock(self.state, self.actor, self.headers, false).await?;
                scope.recheck(id, account, owner, &keys).await?;
                scope.tx.commit().await?;
            }
            Err(e) => return Err(e),
        }
        Ok(keys)
    }

    /// Drafts and SMTP require a full mailbox, never a delegated folder.
    pub(super) async fn writer(
        state: &'a AppState,
        actor: &'a Actor,
        headers: &'a HeaderMap,
        id: i32,
    ) -> Result<(Transaction<'static, Postgres>, Account, Owner), ApiError> {
        actor.require_web_session(headers)?;
        let mut scope = Self::lock(state, actor, headers, true).await?;
        let (account, owner) = scope.mailbox(id).await?;
        if !owner.full(actor.user.id) {
            return Err(unavailable());
        }
        Ok((scope.tx, account, owner))
    }
}

#[derive(Deserialize)]
pub(super) struct Page {
    #[serde(default)]
    pub skip: i64,
    pub limit: Option<i64>,
}
impl Page {
    pub(super) fn size(&self) -> Result<i64, ApiError> {
        let n = self.limit.unwrap_or(50);
        if self.skip < 0 || n < 1 {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid page",
            ));
        }
        Ok(n)
    }
}

pub(super) async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let mut scope = Access::lock(&state, &actor, &headers, false).await?;
    let entries = runtime::mail_accounts(
        &mut scope.tx, actor.user.id, scope.global, page.skip, page.size()?,
    ).await?;
    scope.tx.commit().await?;
    Ok(Json(entries.into_iter().map(|e| {
        json!({"id":e.id,"agent_id":e.agent_id,"user_id":e.user_id,"owner":e.label,
            "avatar_url":e.avatar_url,"has_avatar":e.has_avatar,
            "service":e.service,"email":e.email,"shared":false,"live_updates":true})
    }).collect()))
}
