use serde::{Deserialize, Serialize};

use super::{Kind, Object};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Sender {
    Structural(Structural),
    Object(Kind),
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Structural {
    AccessMethod,
    Cast,
    Transform,
    ForeignDataWrapper,
    ForeignServer,
    UserMapping,
    Publication,
    Subscription,
    EventTrigger,
    Language,
    Operator,
    OperatorClass,
    OperatorFamily,
    DefaultPrivileges,
    Schema,
    Table,
    Column,
    Enum,
    Migration,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Create,
    Alter,
    Drop,
    Rename,
    Enable,
    Disable,
    Execute,
}

#[derive(Clone, Copy)]
pub struct Subject<'a> {
    pub schema: &'a str,
    pub object: &'a str,
    pub parent: Option<&'a str>,
    pub sender: Sender,
}

impl<'a> Subject<'a> {
    pub fn structural(sender: Structural, schema: &'a str, object: &'a str) -> Self {
        Self {
            schema,
            object,
            parent: None,
            sender: Sender::Structural(sender),
        }
    }

    pub fn column(schema: &'a str, table: &'a str, column: &'a str) -> Self {
        Self {
            parent: Some(table),
            ..Self::structural(Structural::Column, schema, column)
        }
    }

    pub fn object(schema: &'a str, object: &'a Object) -> Self {
        Self {
            schema,
            object: &object.name,
            parent: object.owning_table(),
            sender: Sender::Object(object.kind),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Event {
    pub schema: String,
    pub object: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub sender: Sender,
    pub action: Action,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub listeners: Vec<String>,
}

impl Event {
    pub fn new(subject: Subject<'_>, action: Action) -> Self {
        Self {
            schema: subject.schema.into(),
            object: subject.object.into(),
            parent: subject.parent.map(str::to_owned),
            sender: subject.sender,
            action,
            listeners: Vec::new(),
        }
    }

    pub fn notify(&mut self, rules: &[Listener], blockers: &mut Vec<String>) {
        for rule in rules {
            if !rule.selector.matches(self) {
                continue;
            }
            self.listeners.push(rule.name.clone());
            if rule.effect == Effect::NoExec {
                blockers.push(format!(
                    "DDL listener {} stopped {:?} on {}.{}",
                    rule.name, self.action, self.schema, self.object
                ));
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Listener {
    pub name: String,
    #[serde(default)]
    selector: Selector,
    effect: Effect,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Selector {
    sender: Option<Sender>,
    action: Option<Action>,
    schema: Option<String>,
    object: Option<String>,
    parent: Option<String>,
}

impl Selector {
    fn matches(&self, event: &Event) -> bool {
        self.sender.is_none_or(|sender| sender == event.sender)
            && self.action.is_none_or(|action| action == event.action)
            && self
                .schema
                .as_ref()
                .is_none_or(|schema| *schema == event.schema)
            && self
                .object
                .as_ref()
                .is_none_or(|object| *object == event.object)
            && self
                .parent
                .as_ref()
                .is_none_or(|parent| event.parent.as_ref() == Some(parent))
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Effect {
    Record,
    NoExec,
}
