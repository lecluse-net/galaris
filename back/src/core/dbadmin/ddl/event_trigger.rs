use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{PgConnection, types::Json};

use super::{
    Ddl,
    event::{Action, Structural, Subject},
    ident, literal, migrate, qualified,
};
use crate::core::dbadmin::DbAdminError;

const DROP_ORDER: u8 = 7;
const METADATA_ORDER: u8 = migrate::CLEANUP_ORDER + 1;
const ACTIVATE_ORDER: u8 = METADATA_ORDER + 1;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EventTrigger {
    event: Event,
    function: Function,
    #[serde(
        default,
        deserialize_with = "command_tags",
        skip_serializing_if = "BTreeSet::is_empty"
    )]
    tags: BTreeSet<String>,
    #[serde(default)]
    mode: Mode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
    comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Function {
    schema: String,
    name: String,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Event {
    DdlCommandStart,
    DdlCommandEnd,
    SqlDrop,
    TableRewrite,
    Login,
}

impl Event {
    fn keyword(self) -> &'static str {
        match self {
            Self::DdlCommandStart => "ddl_command_start",
            Self::DdlCommandEnd => "ddl_command_end",
            Self::SqlDrop => "sql_drop",
            Self::TableRewrite => "table_rewrite",
            Self::Login => "login",
        }
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    Origin,
    Disabled,
    Replica,
    Always,
}

impl Mode {
    fn keyword(self) -> &'static str {
        match self {
            Self::Origin => "ENABLE",
            Self::Disabled => "DISABLE",
            Self::Replica => "ENABLE REPLICA",
            Self::Always => "ENABLE ALWAYS",
        }
    }
}

fn command_tags<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeSet<String>, D::Error> {
    Ok(Vec::<String>::deserialize(deserializer)?
        .into_iter()
        .map(|tag| tag.to_ascii_uppercase())
        .collect())
}

fn valid_identifier(name: &str) -> bool {
    !name.is_empty() && !name.contains('\0')
}

impl EventTrigger {
    fn valid(&self) -> bool {
        valid_identifier(&self.function.schema)
            && valid_identifier(&self.function.name)
            && self.owner.as_deref().is_none_or(valid_identifier)
            && self
                .comment
                .as_ref()
                .is_none_or(|comment| !comment.contains('\0'))
            && (self.event != Event::Login || self.tags.is_empty())
            && self.tags.iter().all(|tag| valid_identifier(tag))
    }

    fn same_definition(&self, desired: &Self) -> bool {
        self.event == desired.event
            && self.function == desired.function
            && self.tags == desired.tags
    }

    fn create(&self, name: &str) -> String {
        let tags = if self.tags.is_empty() {
            String::new()
        } else {
            let values = self
                .tags
                .iter()
                .map(|tag| literal(tag))
                .collect::<Vec<_>>()
                .join(", ");
            format!(" WHEN TAG IN ({values})")
        };
        let function = qualified(&self.function.schema, &self.function.name);
        format!(
            "CREATE EVENT TRIGGER {} ON {}{tags} EXECUTE FUNCTION {function}()",
            ident(name),
            self.event.keyword(),
        )
    }
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
) -> Result<BTreeMap<String, EventTrigger>, DbAdminError> {
    let rows = sqlx::query_as::<_, (String, Json<EventTrigger>)>(
        "SELECT t.evtname::text, jsonb_build_object(
             'event', t.evtevent, 'tags', coalesce(t.evttags, ARRAY[]::text[]),
             'function', jsonb_build_object('schema', n.nspname, 'name', p.proname),
             'mode', CASE t.evtenabled WHEN 'O' THEN 'origin' WHEN 'D' THEN 'disabled'
                    WHEN 'R' THEN 'replica' WHEN 'A' THEN 'always' END,
             'owner', pg_get_userbyid(t.evtowner),
             'comment', obj_description(t.oid, 'pg_event_trigger')
         )
         FROM pg_event_trigger t
         JOIN pg_proc p ON p.oid = t.evtfoid
         JOIN pg_namespace n ON n.oid = p.pronamespace
         WHERE NOT EXISTS (SELECT FROM pg_depend d
             WHERE d.classid = 'pg_event_trigger'::regclass AND d.objid = t.oid
               AND d.refclassid = 'pg_extension'::regclass AND d.deptype = 'e')",
    )
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, Json(trigger))| (name, trigger))
        .collect())
}

pub(super) fn validate(ddl: &Ddl) -> Result<(), DbAdminError> {
    for (name, trigger) in &ddl.event_triggers {
        if !valid_identifier(name) || !trigger.valid() || ddl.remove_event_triggers.contains(name) {
            return Err(DbAdminError::Plan(format!(
                "Invalid or conflicting event trigger {name:?}"
            )));
        }
    }
    if ddl
        .remove_event_triggers
        .iter()
        .any(|name| !valid_identifier(name))
    {
        return Err(DbAdminError::Message("Invalid event trigger removal"));
    }
    Ok(())
}

pub(super) fn plan(before: &Ddl, after: &Ddl, prune: bool, plan: &mut super::plan::Plan) {
    for name in &after.remove_event_triggers {
        if before.event_triggers.contains_key(name) {
            let subject = Subject::structural(Structural::EventTrigger, "pg_catalog", name);
            plan.remove(
                prune,
                DROP_ORDER,
                subject,
                format!("DROP EVENT TRIGGER {}", ident(name)),
            );
        }
    }
    for (name, desired) in &after.event_triggers {
        let subject = Subject::structural(Structural::EventTrigger, "pg_catalog", name);
        let current = before.event_triggers.get(name);
        let mut baseline = current;
        if current.is_some_and(|previous| !previous.same_definition(desired)) {
            if !prune {
                plan.blockers.push(format!(
                    "Replacing event trigger {} requires --prune",
                    ident(name)
                ));
                continue;
            }
            plan.push(
                DROP_ORDER,
                subject,
                Action::Drop,
                format!("DROP EVENT TRIGGER {}", ident(name)),
            );
            baseline = None;
        }
        if baseline.is_none() {
            // Event trigger DDL does not fire event triggers. Creating at the end
            // keeps the new policy out of changes that install its dependencies.
            plan.push(
                METADATA_ORDER,
                subject,
                Action::Create,
                desired.create(name),
            );
        }
        let quoted = ident(name);
        if baseline.map(|trigger| trigger.mode).unwrap_or_default() != desired.mode {
            let action = if desired.mode == Mode::Disabled {
                Action::Disable
            } else {
                Action::Enable
            };
            let order = if baseline.is_some() && desired.mode == Mode::Disabled {
                DROP_ORDER
            } else {
                ACTIVATE_ORDER
            };
            plan.push(
                order,
                subject,
                action,
                format!("ALTER EVENT TRIGGER {quoted} {}", desired.mode.keyword()),
            );
        }
        if baseline.and_then(|trigger| trigger.comment.as_ref()) != desired.comment.as_ref() {
            let comment = desired
                .comment
                .as_deref()
                .map_or_else(|| "NULL".into(), literal);
            plan.push(
                METADATA_ORDER,
                subject,
                Action::Alter,
                format!("COMMENT ON EVENT TRIGGER {quoted} IS {comment}"),
            );
        }
        let owner = desired
            .owner
            .as_ref()
            .or_else(|| current.and_then(|trigger| trigger.owner.as_ref()));
        if let Some(owner) = owner
            && baseline.and_then(|trigger| trigger.owner.as_ref()) != Some(owner)
        {
            plan.push(
                METADATA_ORDER,
                subject,
                Action::Alter,
                format!("ALTER EVENT TRIGGER {quoted} OWNER TO {}", ident(owner)),
            );
        }
    }
}
