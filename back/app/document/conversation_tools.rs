//! Document-owned resource policy for Chat inspectors and presentation.
//!
//! A live Services account only delegates the owner scope. It cannot grant
//! access to the Document, any recipient, or the user's Chat/Socket room.

use galaris_database::{Error, Postgres, Transaction, query_scalar};
use galaris_editorial::casefold;
use galaris_share::runtime::{Kind, Policy, State};
use galaris_storage::legacy_read::native_resource_id;
use serde::{Deserialize, Serialize};

use crate::{
    attachments::{self, Reader},
    conversation_access::DocumentAccess,
    standalone_sharing::{Directory, Target, target},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OwnerScope {
    Personal,
    Team,
    All,
}

#[derive(Clone, Copy)]
pub struct Caller {
    pub agent: i32,
    pub owner_scope: OwnerScope,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    InvalidReference,
    InvalidPagination,
    OutsideScope,
    CannotManage,
    CannotRead,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharingArgs {
    pub document_id: String,
    #[serde(default)]
    pub search: String,
    pub kind: Option<Kind>,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "page_size")]
    pub limit: usize,
}

fn page_size() -> usize {
    50
}

#[derive(Serialize)]
pub struct SharingPage {
    #[serde(flatten)]
    pub state: State,
    pub total: usize,
    pub has_more: bool,
}

// Python strips the four ASCII information separators as well as Unicode
// whitespace. Its search is Unicode casefold, not lowercase or accent folding.
fn space(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

pub fn identity(value: &str) -> Result<String, Rejection> {
    let value = value.trim_matches(space);
    native_resource_id(value.strip_prefix("document://").unwrap_or(value))
        .map_err(|_| Rejection::InvalidReference)
}

/// Presentation accepts the existing same-origin routes as well as a UUID or
/// document URI. This resolves an identifier, never opens a URL.
pub fn display_identity(value: &str, app_host: &str) -> Result<String, Rejection> {
    let value = value.trim_matches(space);
    let location = if value.starts_with('/') {
        if value.starts_with("//") {
            return Err(Rejection::InvalidReference);
        }
        value
    } else if let Some((scheme, authority, location)) = origin_parts(value) {
        let Some((owned_scheme, owned_authority, _)) = origin_parts(app_host) else {
            return Err(Rejection::InvalidReference);
        };
        if !owned_scheme.eq_ignore_ascii_case(scheme) || owned_authority != authority {
            return Err(Rejection::InvalidReference);
        }
        location
    } else {
        return identity(value);
    };
    let (location, fragment) = location.split_once('#').unwrap_or((location, ""));
    if !fragment.is_empty() {
        return Err(Rejection::InvalidReference);
    }
    let (path, query) = location
        .split_once('?')
        .ok_or(Rejection::InvalidReference)?;
    if !matches!(path, "/documents" | "/memory/documents") {
        return Err(Rejection::InvalidReference);
    }
    let mut ids = query.split('&').filter_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (form_field(name) == "document_id" && !value.is_empty()).then(|| form_field(value))
    });
    let id = ids.next().ok_or(Rejection::InvalidReference)?;
    if ids.next().is_some() {
        return Err(Rejection::InvalidReference);
    }
    native_resource_id(&id).map_err(|_| Rejection::InvalidReference)
}

fn origin_parts(value: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = value.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let boundary = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, location) = rest.split_at(boundary);
    (!authority.is_empty()).then_some((scheme, authority, location))
}

fn form_field(input: &str) -> String {
    let mut output = Vec::with_capacity(input.len());
    let mut bytes = input.as_bytes().iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let mut probe = bytes.clone();
            if let Some(value) = probe
                .next()
                .and_then(|b| (b as char).to_digit(16))
                .and_then(|hi| {
                    probe
                        .next()
                        .and_then(|b| (b as char).to_digit(16))
                        .map(|lo| hi * 16 + lo)
                })
            {
                output.push(value as u8);
                bytes = probe;
                continue;
            }
        }
        output.push(if byte == b'+' { b' ' } else { byte });
    }
    String::from_utf8_lossy(&output).into_owned()
}

async fn scoped_target(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    caller: Caller,
) -> Result<Option<Target>, Error> {
    DocumentAccess::lock_sharing(tx).await?;
    let Some(target) = target(tx, id, true).await? else {
        return Ok(None);
    };
    let active: bool =
        query_scalar("SELECT EXISTS(SELECT FROM public.agents WHERE id=$1 AND deleted_at IS NULL)")
            .bind(caller.agent)
            .fetch_one(&mut **tx)
            .await?;
    if !active {
        return Ok(None);
    }
    let Some((Kind::Agent, owner)) = target.owner else {
        // Human-held documents have their own ACL, not an Agent-delegation
        // identity. Sharing inspection checks agent ownership separately.
        return Ok(Some(target));
    };
    let delegated = if owner == caller.agent || caller.owner_scope == OwnerScope::All {
        true
    } else if caller.owner_scope == OwnerScope::Team {
        query_scalar(
            "SELECT EXISTS (
               SELECT FROM public.agent_teams own
               JOIN public.agent_teams peer ON peer.team_id=own.team_id
               JOIN public.agent_groups g ON g.id=own.team_id AND g.deleted_at IS NULL
               JOIN public.agents a ON a.id=peer.agent_id AND a.deleted_at IS NULL
               WHERE own.agent_id=$1 AND peer.agent_id=$2
             )",
        )
        .bind(caller.agent)
        .bind(owner)
        .fetch_one(&mut **tx)
        .await?
    } else {
        false
    };
    Ok(delegated.then_some(target))
}

pub async fn sharing(
    tx: &mut Transaction<'_, Postgres>,
    caller: Caller,
    args: SharingArgs,
    directory: Directory,
) -> Result<Result<SharingPage, Rejection>, Error> {
    if !(1..=500).contains(&args.limit) {
        return Ok(Err(Rejection::InvalidPagination));
    }
    let id = match identity(&args.document_id) {
        Ok(id) => id,
        Err(fault) => return Ok(Err(fault)),
    };
    let Some(target) = scoped_target(tx, &id, caller).await? else {
        return Ok(Err(Rejection::OutsideScope));
    };
    let subject = Reader::ManagedAgent(caller.agent);
    let Some((Kind::Agent, owner)) = target.owner else {
        return Ok(Err(Rejection::CannotManage));
    };
    if owner != caller.agent && attachments::permitted(tx, subject, &id, true).await? != Some(true)
    {
        return Ok(Err(Rejection::CannotManage));
    }
    let Some(policy) = Policy::read(tx, &target.share, "document").await? else {
        return Ok(Err(Rejection::OutsideScope));
    };
    let roster = directory(tx).await?;
    let mut state = policy.state(
        target.owner,
        target.lock_version,
        !target.read_only,
        &roster,
    );
    let search = casefold(args.search.trim_matches(space));
    state.options.retain(|option| {
        args.kind.is_none_or(|kind| option.kind == kind)
            && casefold(&option.label).contains(&search)
    });
    let total = state.options.len();
    state.options = state
        .options
        .into_iter()
        .skip(args.offset)
        .take(args.limit)
        .collect();
    Ok(Ok(SharingPage {
        state,
        total,
        has_more: args.offset.saturating_add(args.limit) < total,
    }))
}

/// Check the presentation source in the caller's effect transaction. This
/// never changes sharing, accesses bytes, or checks an eventual room viewer.
pub async fn authorize_show(
    tx: &mut Transaction<'_, Postgres>,
    caller: Caller,
    id: &str,
) -> Result<Result<(), Rejection>, Error> {
    let id = match identity(id) {
        Ok(id) => id,
        Err(fault) => return Ok(Err(fault)),
    };
    if scoped_target(tx, &id, caller).await?.is_none() {
        return Ok(Err(Rejection::OutsideScope));
    }
    Ok(
        if attachments::permitted(tx, Reader::ManagedAgent(caller.agent), &id, false).await?
            == Some(true)
        {
            Ok(())
        } else {
            Err(Rejection::CannotRead)
        },
    )
}
