//! Connection-local policy for the two native Document inspector/presenter
//! ports. This is not a Document ACL or a Conversation freshness proof.

use galaris_database::{Error, Postgres, Transaction, query_scalar};

use crate::function_policy::{Account, Source, State, committed, lock_native_account};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Sharing,
    Show,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Sharing => "document_sharing",
            Self::Show => "document_show",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Personal,
    Team,
    All,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Authority {
    pub account: Account,
    pub policy_source: Source,
    pub scope: Scope,
}

/// Run inside the call's transaction. The canonical Service policy fence
/// prevents changes to this account while the caller owns the inspector or
/// presentation effect. An offered Ask is not authorization to execute.
pub async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    kind: Kind,
    expected: Option<Account>,
) -> Result<Option<Authority>, Error> {
    let Some(account) = lock_native_account(tx, agent, "document").await? else {
        return Ok(None);
    };
    if expected.is_some_and(|offered| offered != account) {
        return Ok(None);
    }
    let Some(decision) = committed(tx, account, kind.name(), "tool", State::Enabled).await? else {
        return Ok(None);
    };
    if decision.state != State::Enabled {
        return Ok(None);
    }
    let local = query_scalar::<_, Option<String>>(
        "SELECT param_value FROM public.connection_params
         WHERE connection_id=$1 AND param_name='services.management_scope' FOR SHARE",
    )
    .bind(account.connection)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let scope = match local.as_deref() {
        None | Some("personal") => Scope::Personal,
        Some("team") => Scope::Team,
        Some("all") => Scope::All,
        Some(_) => return Ok(None),
    };
    Ok(Some(Authority {
        account,
        policy_source: decision.source,
        scope,
    }))
}
