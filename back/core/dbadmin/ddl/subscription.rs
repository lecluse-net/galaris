use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    Ddl,
    event::{Action, Structural, Subject},
    ident, literal,
    plan::Plan,
};
use crate::core::dbadmin::DbAdminError;

const DISCONNECTED: &str = "host=/dev/null";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Subscription {
    pub publications: BTreeSet<String>,
    pub slot: Option<String>,
    pub service: Option<String>,
    pub enabled: bool,
    pub binary: bool,
    pub streaming: String,
    pub synchronous_commit: String,
    pub two_phase: bool,
    pub disable_on_error: bool,
    pub password_required: bool,
    pub run_as_owner: bool,
    pub origin: String,
    pub failover: bool,
    pub owner: Option<String>,
    pub comment: Option<String>,
    #[serde(skip)]
    disconnected: bool,
}

impl Default for Subscription {
    fn default() -> Self {
        Self {
            publications: BTreeSet::new(),
            slot: None,
            service: None,
            enabled: false,
            binary: false,
            streaming: "off".into(),
            synchronous_commit: "off".into(),
            two_phase: false,
            disable_on_error: false,
            password_required: true,
            run_as_owner: false,
            origin: "any".into(),
            failover: false,
            owner: None,
            comment: None,
            disconnected: false,
        }
    }
}

fn valid_service(service: &str) -> bool {
    !service.is_empty()
        && service
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(in crate::core::dbadmin) fn valid_slot(slot: &str) -> bool {
    !slot.is_empty()
        && slot.len() <= 63
        && slot
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

impl Subscription {
    fn valid(&self) -> bool {
        self.slot.as_deref().is_none_or(valid_slot)
            && (!self.enabled || self.slot.is_some())
            && self.service.as_deref().is_none_or(valid_service)
            && self.owner.as_ref().is_none_or(|name| !name.is_empty())
            && !self.publications.is_empty()
            && self.publications.iter().all(|name| !name.is_empty())
            && matches!(self.streaming.as_str(), "off" | "on" | "parallel")
            && matches!(
                self.synchronous_commit.as_str(),
                "off" | "local" | "remote_write" | "on" | "remote_apply"
            )
            && matches!(self.origin.as_str(), "any" | "none")
    }

    fn connection(&self) -> String {
        self.service
            .as_ref()
            .map(|name| format!("service={name}"))
            .unwrap_or_else(|| DISCONNECTED.into())
    }

    fn publications(&self) -> String {
        self.publications
            .iter()
            .map(|name| ident(name))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn slot(&self) -> String {
        self.slot
            .as_deref()
            .map(literal)
            .unwrap_or_else(|| "NONE".into())
    }

    fn local_settings(&self) -> [(&'static str, String); 7] {
        [
            ("binary", self.binary.to_string()),
            ("streaming", literal(&self.streaming)),
            ("synchronous_commit", literal(&self.synchronous_commit)),
            ("disable_on_error", self.disable_on_error.to_string()),
            ("password_required", self.password_required.to_string()),
            ("run_as_owner", self.run_as_owner.to_string()),
            ("origin", literal(&self.origin)),
        ]
    }
}

fn settings_sql(settings: impl Iterator<Item = (&'static str, String)>) -> String {
    settings
        .map(|(key, value)| format!("{key} = {value}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn validate(ddl: &Ddl) -> Result<(), DbAdminError> {
    if ddl.subscriptions.iter().any(|(name, spec)| {
        name.is_empty() || !spec.valid() || ddl.remove_subscriptions.contains(name)
    }) || ddl.remove_subscriptions.iter().any(String::is_empty)
    {
        return Err(DbAdminError::Message(
            "Invalid or conflicting subscription declaration",
        ));
    }
    Ok(())
}

pub async fn inspect(
    connection: &mut PgConnection,
) -> Result<BTreeMap<String, Subscription>, DbAdminError> {
    let may_read_service: bool = sqlx::query_scalar(
        "SELECT has_column_privilege('pg_catalog.pg_subscription', 'subconninfo', 'SELECT')",
    )
    .fetch_one(&mut *connection)
    .await?;
    // Extract only a plain service alias in PostgreSQL. Legacy DSNs are opaque,
    // even to a caller with privileges on the connection string.
    let (service, disconnected) = if may_read_service {
        (
            "substring(s.subconninfo FROM '^service=([a-zA-Z0-9_.-]+)$')",
            "s.subconninfo = 'host=/dev/null'",
        )
    } else {
        ("NULL::text", "false")
    };
    let rows: Vec<(String, Json<Subscription>, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT s.subname::text, jsonb_build_object(
            'publications', s.subpublications, 'slot', s.subslotname, 'service', {service},
            'enabled', s.subenabled, 'binary', s.subbinary,
            'streaming', CASE s.substream WHEN 'f' THEN 'off' WHEN 't' THEN 'on' ELSE 'parallel' END,
            'synchronous_commit', s.subsynccommit, 'two_phase', s.subtwophasestate <> 'd',
            'disable_on_error', s.subdisableonerr, 'password_required', s.subpasswordrequired,
            'run_as_owner', s.subrunasowner, 'origin', s.suborigin, 'failover', s.subfailover,
            'owner', pg_get_userbyid(s.subowner), 'comment', obj_description(s.oid, 'pg_subscription')
         ), {disconnected}
         FROM pg_catalog.pg_subscription s WHERE s.subdbid = (SELECT oid FROM pg_database WHERE datname = current_database())"
    ))).fetch_all(connection).await?;
    Ok(rows
        .into_iter()
        .map(|(name, Json(mut body), disconnected)| {
            body.disconnected = disconnected;
            (name, body)
        })
        .collect())
}

pub(super) fn plan(before: &Ddl, desired: &Ddl, prune: bool, plan: &mut Plan) {
    for (name, target) in &desired.subscriptions {
        let subject = Subject::structural(Structural::Subscription, "pg_catalog", name);
        let quoted = ident(name);
        let alter = format!("ALTER SUBSCRIPTION {quoted}");
        let previous = before.subscriptions.get(name);
        if let Some(old) = previous {
            if old.failover != target.failover {
                plan.blockers.push(format!(
                    "Use dbadmin replication failover for subscription {quoted}"
                ));
                continue;
            }
            if old.two_phase != target.two_phase {
                plan.blockers.push(format!("Changing two_phase on {quoted} requires PostgreSQL to recreate the subscription"));
                continue;
            }
            if target.enabled && old.disconnected && target.service.is_none() {
                plan.blockers.push(format!(
                    "Assign a PostgreSQL service before enabling subscription {quoted}"
                ));
                continue;
            }
            if old.enabled && !target.enabled {
                plan.push(82, subject, Action::Disable, format!("{alter} DISABLE"));
            }
            if target.service.is_some() && old.service != target.service {
                plan.push(
                    82,
                    subject,
                    Action::Alter,
                    format!("{alter} CONNECTION {}", literal(&target.connection())),
                );
            }
            if old.publications != target.publications {
                plan.push(
                    82,
                    subject,
                    Action::Alter,
                    format!(
                        "{alter} SET PUBLICATION {} WITH (refresh = false)",
                        target.publications()
                    ),
                );
            }
            if old.slot != target.slot {
                plan.push(
                    82,
                    subject,
                    Action::Alter,
                    format!("{alter} SET (slot_name = {})", target.slot()),
                );
            }
            let settings = settings_sql(
                old.local_settings()
                    .into_iter()
                    .zip(target.local_settings())
                    .filter(|(old, new)| old != new)
                    .map(|(_, new)| new),
            );
            if !settings.is_empty() {
                plan.push(
                    82,
                    subject,
                    Action::Alter,
                    format!("{alter} SET ({settings})"),
                );
            }
            if !old.enabled && target.enabled {
                plan.push(85, subject, Action::Enable, format!("{alter} ENABLE"));
            }
        } else {
            if target.enabled {
                plan.blockers.push(format!("Create subscription {quoted} disabled and prepare its publisher before enabling it"));
                continue;
            }
            plan.push(
                82,
                subject,
                Action::Create,
                format!(
                    "CREATE SUBSCRIPTION {quoted} CONNECTION {} PUBLICATION {} WITH
                 (connect = false, slot_name = {}, two_phase = {}, failover = {}, {})",
                    literal(&target.connection()),
                    target.publications(),
                    target.slot(),
                    target.two_phase,
                    target.failover,
                    settings_sql(target.local_settings().into_iter()),
                ),
            );
        }
        if previous.and_then(|old| old.comment.as_ref()) != target.comment.as_ref() {
            let comment = target
                .comment
                .as_deref()
                .map(literal)
                .unwrap_or_else(|| "NULL".into());
            plan.push(
                83,
                subject,
                Action::Alter,
                format!("COMMENT ON SUBSCRIPTION {quoted} IS {comment}"),
            );
        }
        if let Some(owner) = &target.owner
            && previous.and_then(|old| old.owner.as_ref()) != Some(owner)
        {
            plan.push(
                84,
                subject,
                Action::Alter,
                format!("{alter} OWNER TO {}", ident(owner)),
            );
        }
    }
    for name in &desired.remove_subscriptions {
        let Some(old) = before.subscriptions.get(name) else {
            continue;
        };
        let subject = Subject::structural(Structural::Subscription, "pg_catalog", name);
        let quoted = ident(name);
        if prune {
            if old.enabled {
                plan.push(
                    14,
                    subject,
                    Action::Disable,
                    format!("ALTER SUBSCRIPTION {quoted} DISABLE"),
                );
            }
            let guard = format!(
                "BEGIN
                    IF EXISTS (SELECT FROM pg_subscription_rel r
                               JOIN pg_subscription s ON s.oid = r.srsubid
                               WHERE s.subname = {} AND s.subdbid = (SELECT oid FROM pg_database WHERE datname = current_database())
                               AND r.srsubstate <> 'r')
                    THEN RAISE EXCEPTION 'Subscription has unfinished table synchronization' USING ERRCODE = '55000'; END IF;
                 END", literal(name));
            plan.push(
                14,
                subject,
                Action::Alter,
                format!("DO {}", literal(&guard)),
            );
            if old.slot.is_some() {
                plan.push(
                    14,
                    subject,
                    Action::Alter,
                    format!("ALTER SUBSCRIPTION {quoted} SET (slot_name = NONE)"),
                );
            }
        }
        plan.remove(prune, 15, subject, format!("DROP SUBSCRIPTION {quoted}"));
    }
}
