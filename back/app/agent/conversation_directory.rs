//! Agent-facing directory. The caller authorizes the exact Service function
//! before entering these reads; an HTTP manager projection is not a substitute.
//! The additional AgentAdmin delegation for agent_team_list is rechecked here.

use std::{future::Future, pin::Pin};

use galaris_database::{Error, PgRow, Postgres, Row, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};

#[path = "conversation_directory_profile.rs"]
mod profile;
pub use profile::agent_get;

#[cfg(test)]
#[path = "conversation_directory_tests.rs"]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

const PAGE_MAX_CHARS: usize = 4_000;

#[derive(Debug)]
pub enum ReadFault {
    Arguments,
    MissingTeam,
    MissingAgent,
    Denied,
    Busy,
    UnsupportedProfile,
    Storage(Error),
    Encoding(serde_json::Error),
}

impl From<Error> for ReadFault {
    fn from(error: Error) -> Self {
        Self::Storage(error)
    }
}

impl From<serde_json::Error> for ReadFault {
    fn from(error: serde_json::Error) -> Self {
        Self::Encoding(error)
    }
}

fn fifty() -> i64 {
    50
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentList {
    #[serde(default)]
    pub offset: i64,
    #[serde(default = "fifty")]
    pub limit: i64,
    pub team_id: Option<i64>,
    pub team_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentGet {
    pub agent_id: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamList {
    #[serde(default)]
    pub search: String,
    #[serde(default)]
    pub offset: i64,
    #[serde(default = "fifty")]
    pub limit: i64,
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    Agent,
    User,
}

impl MemberKind {
    fn label(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::User => "user",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamMembers {
    pub team_id: i64,
    pub kind: Option<MemberKind>,
    #[serde(default)]
    pub search: String,
    #[serde(default)]
    pub offset: i64,
    #[serde(default = "fifty")]
    pub limit: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentTeamList {
    pub agent_id: i64,
    #[serde(default)]
    pub skip: i64,
    #[serde(default = "fifty")]
    pub limit: i64,
}

#[derive(Serialize)]
struct AgentEntry {
    id: i32,
    agent_id: i32,
    resource_uri: String,
    code: String,
    name: String,
    job_title: String,
    avatar_uri: Option<String>,
}

#[derive(Serialize)]
struct TeamIdentity {
    id: i32,
    agent_id: Option<()>,
    name: String,
}

#[derive(Serialize)]
struct TeamEntry {
    #[serde(flatten)]
    identity: TeamIdentity,
    description: String,
    human_count: i64,
    agent_count: i64,
}

#[derive(Serialize)]
struct TeamMember {
    kind: MemberKind,
    id: i32,
    agent_id: Option<i32>,
    name: String,
    code: Option<String>,
    job_title: Option<String>,
    resource_uri: Option<String>,
}

#[derive(Serialize)]
struct Page<T> {
    items: Vec<T>,
    count: usize,
    offset: i64,
    limit: i64,
    has_more: bool,
    next_offset: Option<i64>,
}

#[derive(Serialize)]
struct TeamMemberPage {
    #[serde(flatten)]
    page: Page<TeamMember>,
    team: TeamIdentity,
}

#[derive(Serialize)]
struct AgentMembership {
    agent_id: i32,
    id: i32,
    name: String,
    order: i32,
    present: bool,
}

#[derive(Serialize)]
pub struct AgentTeamPage {
    agent_id: i32,
    items: Vec<AgentMembership>,
    total: i64,
    skip: i64,
    limit: i64,
}

fn validate_page(offset: i64, limit: i64) -> Result<(), ReadFault> {
    if offset < 0 || !(1..=crate::browse::MAX_LIMIT).contains(&limit) {
        return Err(ReadFault::Arguments);
    }
    Ok(())
}

fn whitespace(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

fn search_text(search: &str) -> Result<String, ReadFault> {
    if search.chars().count() > 200 {
        return Err(ReadFault::Arguments);
    }
    Ok(search.trim_matches(whitespace).to_lowercase())
}

fn preview(value: String, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value;
    }
    let prefix = value.chars().take(limit - 3).collect::<String>();
    format!("{}...", prefix.trim_end_matches(whitespace))
}

fn agent_preview(value: &str, limit: usize) -> String {
    preview(value.replace('\n', " "), limit)
}

fn team_preview(value: &str, limit: usize) -> String {
    // Match str.splitlines(), including a terminal separator and CRLF as a
    // single break. Agent previews historically replace only LF instead.
    let mut lines = Vec::new();
    let mut start = 0;
    let mut it = value.char_indices().peekable();
    while let Some((index, c)) = it.next() {
        if matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'
                ..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            lines.push(&value[start..index]);
            start = index + c.len_utf8();
            if c == '\r' && it.peek().is_some_and(|(_, next)| *next == '\n') {
                it.next();
                start += 1;
            }
        }
    }
    if start < value.len() {
        lines.push(&value[start..]);
    }
    preview(lines.join(" "), limit)
}

fn bounded<T: Serialize>(
    entries: Vec<T>,
    offset: i64,
    limit: i64,
    budget: usize,
) -> Result<Page<T>, ReadFault> {
    let returned = entries.len();
    let mut page = Page {
        items: Vec::new(),
        count: 0,
        offset,
        limit,
        has_more: returned > 0,
        next_offset: (returned > 0).then_some(offset),
    };
    for entry in entries.into_iter().take(limit as usize) {
        page.items.push(entry);
        page.count = page.items.len();
        page.has_more = returned > page.count;
        page.next_offset = page
            .has_more
            .then(|| offset.saturating_add(page.count as i64));
        if serde_json::to_string(&page)?.chars().count() > budget {
            page.items.pop();
            break;
        }
    }
    page.count = page.items.len();
    page.has_more = returned > page.count;
    page.next_offset = page
        .has_more
        .then(|| offset.saturating_add(page.count as i64));
    Ok(page)
}

/// Compact global directory, intentionally different from the human browse
/// API. Both optional filters constrain the *same* active team membership.
pub async fn agent_list(tx: &mut Tx<'_>, args: AgentList) -> Result<String, ReadFault> {
    validate_page(args.offset, args.limit)?;
    if args.team_id.is_some_and(|id| id <= 0) {
        return Err(ReadFault::Arguments);
    }
    let team_name = if let Some(name) = args.team_name {
        let trimmed = name.trim_matches(whitespace);
        if trimmed.is_empty() || name.chars().count() > 255 {
            return Err(ReadFault::Arguments);
        }
        Some(trimmed.to_lowercase())
    } else {
        None
    };
    let rows = query(
        "SELECT a.id,a.code,a.first_name,a.last_name,a.job_title,a.avatar IS NOT NULL AS has_avatar
         FROM public.agents a WHERE a.deleted_at IS NULL
           AND (($1::bigint IS NULL AND $2::text IS NULL) OR EXISTS (
               SELECT FROM public.agent_teams m
               JOIN public.agent_groups t ON t.id=m.team_id AND t.deleted_at IS NULL
               WHERE m.agent_id=a.id AND ($1::bigint IS NULL OR t.id=$1)
                 AND ($2::text IS NULL OR lower(t.name)=$2)))
         ORDER BY lower(a.first_name) COLLATE \"und-x-icu\",lower(a.last_name) COLLATE \"und-x-icu\",a.id
         OFFSET $3 LIMIT $4",
    ).bind(args.team_id).bind(team_name).bind(args.offset).bind(args.limit + 1)
        .fetch_all(&mut **tx).await?;
    let entries = rows
        .iter()
        .map(|row| {
            let id = row.try_get("id")?;
            let first = row.try_get::<&str, _>("first_name")?;
            let last = row.try_get::<&str, _>("last_name")?;
            let name = format!("{first} {last}");
            let avatar = row.try_get::<bool, _>("has_avatar")?;
            Ok::<_, Error>(AgentEntry {
                id,
                agent_id: id,
                resource_uri: format!("galaris://agent/{id}"),
                code: agent_preview(row.try_get("code")?, 100),
                name: agent_preview(name.trim_matches(whitespace), 200),
                job_title: agent_preview(
                    row.try_get::<Option<&str>, _>("job_title")?.unwrap_or(""),
                    100,
                ),
                avatar_uri: avatar.then(|| format!("galaris://agent/{id}/avatar")),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(serde_json::to_string(&bounded(
        entries,
        args.offset,
        args.limit,
        PAGE_MAX_CHARS,
    )?)?)
}

fn identity(row: &PgRow) -> Result<TeamIdentity, Error> {
    Ok(TeamIdentity {
        id: row.try_get("team_id")?,
        agent_id: None,
        name: team_preview(row.try_get("team_name")?, 200),
    })
}

/// The MCP directory lists live teams, including empty ones, without reading
/// manager objects or email. Search treats % and _ as literal characters.
pub async fn team_list(tx: &mut Tx<'_>, args: TeamList) -> Result<String, ReadFault> {
    validate_page(args.offset, args.limit)?;
    let search = search_text(&args.search)?;
    let rows = query(
        "WITH team_page AS MATERIALIZED (
           SELECT id,name,description,\"order\" FROM public.agent_groups
           WHERE deleted_at IS NULL AND strpos(lower(name),$1)>0
           ORDER BY \"order\",name,id OFFSET $2 LIMIT $3
         ) SELECT t.id AS team_id,t.name AS team_name,t.description,
             (SELECT count(*) FROM public.team_users m JOIN public.users u ON u.id=m.user_id
                WHERE m.team_id=t.id AND u.is_active) AS human_count,
             (SELECT count(*) FROM public.agent_teams m JOIN public.agents a ON a.id=m.agent_id
                WHERE m.team_id=t.id AND a.deleted_at IS NULL) AS agent_count
         FROM team_page t ORDER BY t.\"order\",t.name,t.id",
    )
    .bind(search)
    .bind(args.offset)
    .bind(args.limit + 1)
    .fetch_all(&mut **tx)
    .await?;
    let entries = rows
        .iter()
        .map(|row| {
            Ok::<_, Error>(TeamEntry {
                identity: identity(row)?,
                description: team_preview(row.try_get("description")?, 300),
                human_count: row.try_get("human_count")?,
                agent_count: row.try_get("agent_count")?,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(serde_json::to_string(&bounded(
        entries,
        args.offset,
        args.limit,
        PAGE_MAX_CHARS,
    )?)?)
}

/// Current membership uses an unambiguous (kind, id), active humans, and a
/// neutral ID fallback. No login email or human account attributes are read.
pub async fn team_members(tx: &mut Tx<'_>, args: TeamMembers) -> Result<String, ReadFault> {
    validate_page(args.offset, args.limit)?;
    if args.team_id <= 0 {
        return Err(ReadFault::Arguments);
    }
    let search = search_text(&args.search)?;
    let rows = query(
        "WITH live_team AS MATERIALIZED (
           SELECT id,name FROM public.agent_groups WHERE id=$1 AND deleted_at IS NULL
         ), page AS MATERIALIZED (
           SELECT * FROM (
             SELECT 'user'::text AS kind,u.id,coalesce(nullif(trim(u.display_name),''),'User ' || u.id::text) AS name,
                    NULL::text AS code,NULL::text AS job_title
             FROM live_team t JOIN public.team_users m ON m.team_id=t.id
             JOIN public.users u ON u.id=m.user_id WHERE u.is_active
             UNION ALL
             SELECT 'agent',a.id,coalesce(nullif(trim(a.first_name || ' ' || a.last_name),''),a.code),
                    a.code,a.job_title
             FROM live_team t JOIN public.agent_teams m ON m.team_id=t.id
             JOIN public.agents a ON a.id=m.agent_id WHERE a.deleted_at IS NULL
           ) members WHERE ($2::text IS NULL OR kind=$2) AND strpos(lower(name),$3)>0
           ORDER BY lower(name),kind,id OFFSET $4 LIMIT $5
         ) SELECT t.id AS team_id,t.name AS team_name,p.kind,p.id,p.name,p.code,p.job_title
         FROM live_team t LEFT JOIN page p ON true ORDER BY lower(p.name),p.kind,p.id",
    ).bind(args.team_id).bind(args.kind.map(MemberKind::label)).bind(search).bind(args.offset)
        .bind(args.limit + 1).fetch_all(&mut **tx).await?;
    let team = identity(rows.first().ok_or(ReadFault::MissingTeam)?)?;
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(id) = row.try_get::<Option<i32>, _>("id")? else {
            continue;
        };
        let kind = if row.try_get::<&str, _>("kind")? == "agent" {
            MemberKind::Agent
        } else {
            MemberKind::User
        };
        let agent_id = (kind == MemberKind::Agent).then_some(id);
        let optional = |value: Option<&str>| {
            value
                .filter(|item| !item.is_empty())
                .map(|item| team_preview(item, 100))
        };
        entries.push(TeamMember {
            kind,
            id,
            agent_id,
            name: team_preview(row.try_get("name")?, 200),
            code: optional(row.try_get("code")?),
            job_title: optional(row.try_get("job_title")?),
            resource_uri: agent_id.map(|id| format!("galaris://agent/{id}")),
        });
    }
    let budget = PAGE_MAX_CHARS - serde_json::to_string(&team)?.chars().count() - 8;
    Ok(serde_json::to_string(&TeamMemberPage {
        page: bounded(entries, args.offset, args.limit, budget)?,
        team,
    })?)
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum TeamDelegation {
    SharedTeam,
    All,
}

/// Issued by the live AgentAdmin, Service function and manager privilege
/// owners in this transaction. Never a token sent by a model or browser.
pub struct AgentTeamGrant {
    pub manager_user_id: i32,
    pub manager_is_global: bool,
    pub delegation: TeamDelegation,
}

/// Host composition verifies the exact live AgentAdmin account with the
/// authorized function and the local team/all delegation. It verifies
/// AGENT_EDIT and TEAM_ACCESS for the Agent's manager (all active roles,
/// without inheriting the Chat human's selected role), and AGENT_MANAGE_ALL
/// for the manager's optional global scope. Agent rechecks the linked active
/// manager, target and membership scope below.
pub type TeamGrantCheck = for<'a, 'db> fn(
    &'a mut Transaction<'db, Postgres>,
    i32,
) -> Pin<
    Box<dyn Future<Output = Result<AgentTeamGrant, ReadFault>> + Send + 'a>,
>;

/// Recheck the exact target of AgentAdmin's team read, even when a caller
/// already has a saved page. No page, team description or membership preview
/// is loaded. A valid grant stays limited to this transaction.
pub async fn lock_agent_team_target(
    tx: &mut Tx<'_>,
    caller: i32,
    args: &AgentTeamList,
    verify: TeamGrantCheck,
) -> Result<i32, ReadFault> {
    validate_page(args.skip, args.limit)?;
    if args.agent_id == i64::from(caller) {
        return Err(ReadFault::Denied);
    }
    let grant = verify(tx, caller).await?;
    let manager = query_scalar::<_, i32>(
        "SELECT u.id FROM public.agents a JOIN public.users u ON u.id=a.user_id
         WHERE a.id=$1 AND a.deleted_at IS NULL AND u.is_active FOR SHARE OF a,u",
    )
    .bind(caller)
    .fetch_optional(&mut **tx)
    .await?;
    if manager != Some(grant.manager_user_id) {
        return Err(ReadFault::Denied);
    }
    // Team mutations fence current membership with the Team owner's key.
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(1195656264,0)")
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(ReadFault::Busy);
    }
    let Some(target) =
        query("SELECT id,user_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE")
            .bind(args.agent_id)
            .fetch_optional(&mut **tx)
            .await?
    else {
        return Err(
            if grant.manager_is_global && grant.delegation == TeamDelegation::All {
                ReadFault::MissingAgent
            } else {
                ReadFault::Denied
            },
        );
    };
    let target: i32 = if grant.manager_is_global
        || target.try_get::<i32, _>("user_id")? == grant.manager_user_id
    {
        target.try_get("id")?
    } else {
        return Err(ReadFault::Denied);
    };
    if grant.delegation == TeamDelegation::SharedTeam &&
        !query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.agent_teams a JOIN public.agent_teams b ON a.team_id=b.team_id
             JOIN public.agent_groups t ON t.id=a.team_id AND t.deleted_at IS NULL
             WHERE a.agent_id=$1 AND b.agent_id=$2)",
        ).bind(caller).bind(target).fetch_one(&mut **tx).await?
    {
        return Err(ReadFault::Denied);
    }
    Ok(target)
}

/// Administrative list of live teams and whether the authorized target belongs
/// to each. Even team delegation authorizes the *target*, not just a page of
/// overlapping teams. The distinct team_list/team_members calls grant no
/// delegation. Scope and output are read in this transaction.
pub async fn agent_team_list(
    tx: &mut Tx<'_>,
    caller: i32,
    args: AgentTeamList,
    verify: TeamGrantCheck,
) -> Result<AgentTeamPage, ReadFault> {
    let target = lock_agent_team_target(tx, caller, &args, verify).await?;
    let rows = query(
        "WITH page AS MATERIALIZED (
           SELECT t.id,t.name,t.\"order\",EXISTS(SELECT FROM public.agent_teams m
                WHERE m.team_id=t.id AND m.agent_id=$1) AS present
           FROM public.agent_groups t WHERE t.deleted_at IS NULL ORDER BY t.\"order\",t.name,t.id
           OFFSET $2 LIMIT $3
         ), counts AS (SELECT count(*) AS total FROM public.agent_groups WHERE deleted_at IS NULL)
         SELECT p.id,p.name,p.\"order\",p.present,c.total FROM counts c LEFT JOIN page p ON true
         ORDER BY p.\"order\",p.name,p.id",
    )
    .bind(target)
    .bind(args.skip)
    .bind(args.limit)
    .fetch_all(&mut **tx)
    .await?;
    let total = rows.first().map_or(Ok(0), |row| row.try_get("total"))?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(id) = row.try_get::<Option<i32>, _>("id")? {
            items.push(AgentMembership {
                agent_id: target,
                id,
                name: row.try_get("name")?,
                order: row.try_get("order")?,
                present: row.try_get("present")?,
            });
        }
    }
    Ok(AgentTeamPage {
        agent_id: target,
        items,
        total,
        skip: args.skip,
        limit: args.limit,
    })
}
