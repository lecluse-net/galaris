//! Public Task admission. The HTTP host owns authentication and the write transaction.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, sync::LazyLock};

use crate::recent_read::{self, uuid};

pub const CREATED_CHANNEL: &str = "galaris_task_created";
const EFFORTS: &[&str] = &["standard", "high"];
const ROUTES: &[&str] = &["EXEC", "PLAN"];
const REASONING: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];
const STATUSES: &[&str] = &[
    "CREATE", "PAUSE", "DISPATCH", "EXEC", "PLAN", "SUCCESS", "ERROR",
];

pub struct Invalid {
    pub field: Option<&'static str>,
    pub kind: &'static str,
    pub message: String,
}

fn invalid(field: &'static str, kind: &'static str, message: impl Into<String>) -> Invalid {
    Invalid {
        field: Some(field),
        kind,
        message: message.into(),
    }
}

struct Body<'a>(&'a Map<String, Value>);

impl Body<'_> {
    fn get(&self, field: &str) -> Option<&Value> {
        self.0.get(field)
    }

    fn text(&self, field: &'static str, max: Option<usize>) -> Result<Option<String>, Invalid> {
        let Some(value) = self.get(field).filter(|value| !value.is_null()) else {
            return Ok(None);
        };
        let value = value
            .as_str()
            .ok_or_else(|| invalid(field, "string_type", "Input should be a valid string"))?;
        if let Some(max) = max
            && value.chars().count() > max
        {
            return Err(invalid(
                field,
                "string_too_long",
                format!("String should have at most {max} characters"),
            ));
        }
        Ok(Some(value.to_owned()))
    }

    fn optional_uuid(&self, field: &'static str) -> Result<Option<String>, Invalid> {
        self.text(field, None)?
            .map(|value| {
                uuid(&value)
                    .ok_or_else(|| invalid(field, "uuid_parsing", "Input should be a valid UUID"))
            })
            .transpose()
    }

    fn integer(&self, field: &'static str) -> Result<Option<i32>, Invalid> {
        self.wide_integer(field)?
            .map(|value| {
                i32::try_from(value)
                    .map_err(|_| invalid(field, "int_parsing", "Input should be a valid integer"))
            })
            .transpose()
    }

    fn wide_integer(&self, field: &'static str) -> Result<Option<i64>, Invalid> {
        let Some(value) = self.get(field).filter(|value| !value.is_null()) else {
            return Ok(None);
        };
        let integer = value
            .as_i64()
            .or_else(|| {
                value
                    .as_f64()
                    .filter(|n| {
                        !value.is_u64()
                            && n.fract() == 0.0
                            && *n >= i64::MIN as f64
                            && *n < i64::MAX as f64
                    })
                    .map(|n| n as i64)
            })
            .or_else(|| value.as_str().and_then(|n| n.trim().parse().ok()))
            .or_else(|| value.as_bool().map(i64::from));
        integer
            .map(Some)
            .ok_or_else(|| invalid(field, "int_parsing", "Input should be a valid integer"))
    }

    fn boolean(&self, field: &'static str) -> Result<bool, Invalid> {
        let Some(value) = self.get(field) else {
            return Ok(false);
        };
        let parsed = value
            .as_bool()
            .or_else(|| match value.as_i64() {
                Some(0) => Some(false),
                Some(1) => Some(true),
                _ => None,
            })
            .or_else(|| match value.as_str()?.to_ascii_lowercase().as_str() {
                "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
                "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
                _ => None,
            });
        parsed.ok_or_else(|| invalid(field, "bool_parsing", "Input should be a valid boolean"))
    }

    fn object(&self, field: &'static str) -> Result<Option<Value>, Invalid> {
        let Some(value) = self.get(field).filter(|value| !value.is_null()) else {
            return Ok(None);
        };
        value
            .is_object()
            .then(|| Some(value.clone()))
            .ok_or_else(|| invalid(field, "dict_type", "Input should be a valid dictionary"))
    }

    fn choice(
        &self,
        field: &'static str,
        allowed: &[&str],
        default: Option<&str>,
    ) -> Result<Option<String>, Invalid> {
        let value = if self.get(field).is_none() {
            default.map(str::to_owned)
        } else {
            self.text(field, None)?
        };
        let value = value.map(|value| {
            if field == "reasoning_effort_override" && value == "minimal" {
                "low".to_owned()
            } else {
                value
            }
        });
        if value
            .as_deref()
            .is_some_and(|value| !allowed.contains(&value))
            || (value.is_none() && default.is_some())
        {
            return Err(invalid(
                field,
                "literal_error",
                format!("Input should be one of {}", allowed.join(", ")),
            ));
        }
        Ok(value)
    }
}

pub struct Draft {
    label: String,
    objective: Option<String>,
    status: String,
    paused: bool,
    ai: bool,
    feedback: Option<String>,
    cost: f64,
    effort: String,
    forced_route: Option<String>,
    forced_effort: Option<String>,
    reasoning: Option<String>,
    agent: Option<i32>,
    goal: Option<String>,
    requester_agent: Option<i32>,
    messenger_connection: Option<i32>,
    message_platform: Option<String>,
    message_group: Option<String>,
    dispatch_result: Option<Value>,
    execution_result: Option<Value>,
    data: Map<String, Value>,
    messages: Option<Value>,
    parent: Option<String>,
    source: Option<String>,
    topic: Option<String>,
    plan: Option<Value>,
}

impl Draft {
    pub fn parse(json: &Value) -> Result<Self, Invalid> {
        let body = Body(json.as_object().ok_or_else(|| Invalid {
            field: None,
            kind: "model_attributes_type",
            message: "Input should be a valid dictionary or object to extract fields from".into(),
        })?);
        let label = body.text("label", Some(400))?.ok_or_else(|| {
            invalid(
                "label",
                if body.get("label").is_none() {
                    "missing"
                } else {
                    "string_type"
                },
                "A task label is required",
            )
        })?;
        let objective = body
            .text("objective", None)?
            .map(|value| {
                galaris_editorial::normalize_html(
                    &value,
                    galaris_editorial::Profile::RichText,
                    true,
                )
                .map_err(|error| invalid("objective", "value_error", error.to_string()))
            })
            .transpose()?;
        if body.boolean("auto_approve")? {
            return Err(invalid(
                "auto_approve",
                "value_error",
                "Task auto-approval is retired; configure function permissions instead",
            ));
        }
        let cost = body
            .get("cost")
            .map_or(Some(0.0), |value| {
                value
                    .as_f64()
                    .or_else(|| value.as_str().and_then(|n| n.trim().parse().ok()))
                    .or_else(|| value.as_bool().map(|value| if value { 1.0 } else { 0.0 }))
            })
            .filter(|cost| cost.is_finite() && *cost >= 0.0)
            .ok_or_else(|| {
                invalid(
                    "cost",
                    "greater_than_equal",
                    "Input should be greater than or equal to 0",
                )
            })?;
        let messenger_connection = body.integer("messenger_connection_id")?;
        if messenger_connection.is_some_and(|id| id <= 0) {
            return Err(invalid(
                "messenger_connection_id",
                "greater_than",
                "Input should be greater than 0",
            ));
        }
        let messages = body
            .get("messages")
            .filter(|value| !value.is_null())
            .map(parse_messages)
            .transpose()?;
        Ok(Self {
            label,
            objective,
            cost,
            messenger_connection,
            messages,
            status: body
                .choice("status", STATUSES, Some("CREATE"))?
                .expect("required status"),
            paused: body.boolean("paused")?,
            ai: body.boolean("ai")?,
            feedback: body.text("feedback", None)?,
            effort: body
                .choice("effort", EFFORTS, Some("standard"))?
                .expect("required effort"),
            forced_route: body.choice("forced_route", ROUTES, None)?,
            forced_effort: body.choice("forced_effort", EFFORTS, None)?,
            reasoning: body.choice("reasoning_effort_override", REASONING, None)?,
            agent: body.integer("agent_id")?,
            goal: body.optional_uuid("goal_id")?,
            requester_agent: body.integer("requester_agent_id")?,
            message_platform: body.text("message_platform", Some(100))?,
            message_group: body.text("message_group_id", Some(512))?,
            dispatch_result: body.object("dispatch_result")?,
            execution_result: body.object("execution_result")?,
            data: body
                .object("data")?
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default(),
            parent: body.optional_uuid("parent_id")?,
            source: body.optional_uuid("source_task_id")?,
            topic: body.optional_uuid("topic_id")?,
            plan: body.object("plan")?,
        })
    }
}

fn parse_messages(value: &Value) -> Result<Value, Invalid> {
    let messages = value
        .as_array()
        .ok_or_else(|| invalid("messages", "list_type", "Input should be a valid list"))?;
    let mut admitted = Vec::with_capacity(messages.len());
    for message in messages {
        let mut normalized = recent_read::task_message(message.clone())
            .map_err(|_| invalid("messages", "model_attributes_type", "Invalid Task message"))?;
        {
            let body = Body(normalized.as_object().expect("public message object"));
            for key in [
                "external_message_id",
                "platform",
                "service_code",
                "sender_external_id",
                "sender_display_name",
                "recipient_external_id",
                "room_external_id",
                "room_kind",
                "text",
            ] {
                if body.get(key).is_none_or(|item| !item.is_string()) {
                    return Err(invalid(
                        "messages",
                        "string_type",
                        "A Task message text field should be a valid string",
                    ));
                }
            }
            for key in ["sender_contact_label", "reply_to_external_id"] {
                body.text(key, None)
                    .map_err(|err| invalid("messages", err.kind, err.message))?;
            }
            if body.get("resource_uris").is_none_or(|value| {
                !value
                    .as_array()
                    .is_some_and(|values| values.iter().all(Value::is_string))
            }) {
                return Err(invalid(
                    "messages",
                    "list_type",
                    "Task message resource_uris should be a list of strings",
                ));
            }
            let convert = |error: Invalid| invalid("messages", error.kind, error.message);
            let service = body.wide_integer("service_id").map_err(convert)?;
            let sender = body.wide_integer("sender_agent_id").map_err(convert)?;
            let timestamp = body
                .wide_integer("timestamp")
                .map_err(convert)?
                .ok_or_else(|| {
                    invalid(
                        "messages",
                        "int_type",
                        "Task message timestamp should be a valid integer",
                    )
                })?;
            let ai = body.boolean("sender_is_ai").map_err(convert)?;
            normalized["service_id"] = json!(service);
            normalized["sender_agent_id"] = json!(sender);
            normalized["timestamp"] = json!(timestamp);
            normalized["sender_is_ai"] = json!(ai);
        }
        if let Some(items) = normalized["attachments"].as_array_mut() {
            for item in items {
                let body = Body(item.as_object().expect("public attachment object"));
                let size = body
                    .wide_integer("size")
                    .map_err(|err| invalid("messages", err.kind, err.message))?;
                item["size"] = json!(size);
            }
        }
        admitted.push(normalized);
    }
    Ok(Value::Array(admitted))
}

pub struct Actor {
    pub user: i32,
    pub global: bool,
}

pub enum Rejection {
    NotFound,
    PeerForbidden,
    Invalid(Invalid),
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

struct Lineage {
    agent: i32,
    goal: Option<String>,
    topic: Option<String>,
    contact: Option<String>,
    reasoning: Option<String>,
    calendar: Option<String>,
    scope: Option<Value>,
}

async fn managed(db: &mut PgConnection, actor: &Actor, agent: i32) -> Result<(), Rejection> {
    let live = query_scalar::<_, i32>(
        "SELECT id FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(agent)
    .bind(actor.user)
    .bind(actor.global)
    .fetch_optional(db)
    .await?;
    if live.is_some() {
        Ok(())
    } else {
        Err(Rejection::NotFound)
    }
}

async fn lineage(db: &mut PgConnection, actor: &Actor, id: &str) -> Result<Lineage, Rejection> {
    let row = query(
        "SELECT t.agent_id, t.goal_id::text AS goal, t.topic_id::text AS topic,
                t.contact_memory_item_id::text AS contact, t.reasoning_effort_override AS reasoning,
                t.data->>'calendar_trigger_id' AS calendar, t.data->'execution_scope' AS scope
         FROM public.tasks t JOIN public.agents a ON t.agent_id=a.id
         WHERE t.id=$1::text::uuid AND t.deleted_at IS NULL AND a.deleted_at IS NULL
           AND (a.user_id=$2 OR $3) FOR SHARE OF t,a",
    )
    .bind(id)
    .bind(actor.user)
    .bind(actor.global)
    .fetch_optional(db)
    .await?
    .ok_or(Rejection::NotFound)?;
    Ok(Lineage {
        agent: row.try_get("agent_id")?,
        goal: row.try_get("goal")?,
        topic: row.try_get("topic")?,
        contact: row.try_get("contact")?,
        reasoning: row.try_get("reasoning")?,
        calendar: row.try_get("calendar")?,
        scope: row.try_get("scope")?,
    })
}

/// Caller holds the exact TASK_EDIT grant and the optional global-management
/// grant on this transaction. Admission owns all causal and derived metadata.
pub async fn create(
    db: &mut PgConnection,
    actor: Actor,
    mut draft: Draft,
) -> Result<Value, Rejection> {
    let agent = draft.agent.ok_or(Rejection::NotFound)?;
    for required in BTreeSet::from_iter([Some(agent), draft.requester_agent].into_iter().flatten())
    {
        managed(db, &actor, required).await?;
    }
    let parent = match draft.parent.as_deref() {
        Some(id) => Some(lineage(db, &actor, id).await?),
        None => None,
    };
    let source = match draft.source.as_deref() {
        Some(id) => Some(lineage(db, &actor, id).await?),
        None => None,
    };
    if let Some(goal) = &draft.goal {
        let owner = query_scalar::<_, i32>(
            "SELECT g.agent_id FROM public.goals g JOIN public.agents a ON g.agent_id=a.id
             WHERE g.id=$1::text::uuid AND g.deleted_at IS NULL AND a.deleted_at IS NULL
             AND (a.user_id=$2 OR $3) FOR SHARE OF g,a",
        )
        .bind(goal)
        .bind(actor.user)
        .bind(actor.global)
        .fetch_optional(&mut *db)
        .await?;
        if owner.is_none() {
            return Err(Rejection::NotFound);
        }
    }
    let peers = [
        draft.requester_agent,
        parent.as_ref().map(|origin| origin.agent),
        source.as_ref().map(|origin| origin.agent),
    ];
    if peers.iter().flatten().any(|peer| *peer != agent) {
        let installed = query_scalar::<_, Option<String>>(
            "SELECT value FROM public.params WHERE name='galaris.agent_id' FOR SHARE",
        )
        .fetch_optional(&mut *db)
        .await?
        .flatten();
        if let Some(installed) = installed
            && peers.into_iter().flatten().any(|peer| {
                peer != agent && (installed == agent.to_string() || installed == peer.to_string())
            })
        {
            return Err(Rejection::PeerForbidden);
        }
    }

    if let Some(causal) = source.as_ref().or(parent.as_ref()) {
        if draft.goal.is_none() {
            draft.goal.clone_from(&causal.goal);
        }
        if draft.reasoning.is_none() {
            draft.reasoning.clone_from(&causal.reasoning);
        }
        if draft
            .data
            .get("calendar_trigger_id")
            .is_none_or(Value::is_null)
            && let Some(trigger) = &causal.calendar
        {
            draft
                .data
                .insert("calendar_trigger_id".into(), json!(trigger));
        }
    }
    let topic = draft
        .topic
        .as_ref()
        .or_else(|| parent.as_ref().and_then(|row| row.topic.as_ref()))
        .or_else(|| source.as_ref().and_then(|row| row.topic.as_ref()));
    let contact = parent
        .as_ref()
        .and_then(|row| row.contact.as_ref())
        .or_else(|| source.as_ref().and_then(|row| row.contact.as_ref()));
    // Explicit links must still exist at commit. A transport identifier is not
    // a trusted creator or an authority over a different workspace.
    if let Some(topic) = topic {
        let exists = query_scalar::<_, i32>(
            "SELECT 1 FROM public.topics WHERE id=$1::text::uuid FOR KEY SHARE",
        )
        .bind(topic)
        .fetch_optional(&mut *db)
        .await?;
        if exists.is_none() {
            return Err(Rejection::NotFound);
        }
    }
    if let Some(connection) = draft.messenger_connection {
        let exists =
            query_scalar::<_, i32>("SELECT 1 FROM public.connections WHERE id=$1 FOR KEY SHARE")
                .bind(connection)
                .fetch_optional(&mut *db)
                .await?;
        if exists.is_none() {
            return Err(Rejection::NotFound);
        }
    }

    let id: String = query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut *db)
        .await?;
    let objective = draft.objective.as_deref().unwrap_or_default();
    draft.data.remove("objective_blocker");
    draft
        .data
        .insert("_original_demand".into(), json!(objective));
    if draft.paused
        && draft
            .data
            .get("pause_reasons")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    {
        draft.data.insert("pause_reasons".into(), json!(["user"]));
    }
    draft.data.remove("execution_scope");
    draft.data.remove("scope_preflights");
    let scope = match parent.as_ref().or(source.as_ref()) {
        Some(origin) => origin
            .scope
            .as_ref()
            .filter(|scope| !scope.is_null())
            .map(inherit_scope)
            .transpose()?,
        None => Some(root_scope(&id, objective, draft.message_group.as_deref())?),
    };
    if let Some(scope) = scope {
        draft.data.insert("execution_scope".into(), scope);
    }
    let preferred: Option<String> = query_scalar("SELECT language FROM public.users WHERE id=$1")
        .bind(actor.user)
        .fetch_one(&mut *db)
        .await?;
    let fallback = galaris_params::instance_default_language(db).await?;
    let default = galaris_i18n::default_language(fallback.as_deref());
    let language = galaris_i18n::resolve_language(
        preferred.as_deref(),
        draft.data.get("language").and_then(Value::as_str),
        default,
    );
    draft.data.insert("language".into(), json!(language.code()));

    query(
        "INSERT INTO public.tasks (
             id,label,objective_media_type,objective,status,paused,ai,feedback,cost,effort,
             forced_route,forced_effort,reasoning_effort_override,auto_approve,agent_id,goal_id,topic_id,
             contact_memory_item_id,requester_agent_id,requester_user_id,messenger_connection_id,
             message_platform,message_group_id,dispatch_result,execution_result,data,messages,parent_id,
             source_task_id,plan,created_by,updated_by
         ) VALUES (
             $1::text::uuid,$2,'text/html',$3,$4::text::public.taskstatus,$5,$6,$7,$8,$9,
             $10,$11,$12,false,$13,$14::text::uuid,$15::text::uuid,$16::text::uuid,$17,$18,$19,
             $20,$21,$22,$23,$24,$25,$26::text::uuid,$27::text::uuid,$28,$18,$18
         )",
    ).bind(&id).bind(&draft.label).bind(&draft.objective).bind(&draft.status).bind(draft.paused)
        .bind(draft.ai).bind(&draft.feedback).bind(draft.cost).bind(&draft.effort).bind(&draft.forced_route)
        .bind(&draft.forced_effort).bind(&draft.reasoning).bind(agent).bind(&draft.goal).bind(topic).bind(contact)
        .bind(draft.requester_agent).bind(actor.user).bind(draft.messenger_connection).bind(&draft.message_platform)
        .bind(&draft.message_group).bind(&draft.dispatch_result).bind(&draft.execution_result)
        .bind(Value::Object(draft.data)).bind(&draft.messages).bind(&draft.parent).bind(&draft.source).bind(&draft.plan)
        .execute(&mut *db).await?;
    let privileges = if actor.global {
        vec!["AGENT_MANAGE_ALL".into()]
    } else {
        Vec::new()
    };
    let created = recent_read::detail(db, actor.user, &privileges, &id)
        .await?
        .ok_or(Rejection::NotFound)?;
    query("SELECT pg_notify($1, $2)")
        .bind(CREATED_CHANNEL)
        .bind(id)
        .execute(db)
        .await?;
    Ok(created)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Requirement {
    key: String,
    instruction: String,
    source_reference: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    target: String,
    #[serde(default = "any_capability")]
    capability: String,
    requirement_key: String,
    source_reference: String,
}

fn any_capability() -> String {
    "*".into()
}
fn version() -> String {
    "galaris.execution-scope/v1".into()
}
fn one() -> u64 {
    1
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    #[serde(default = "version")]
    schema_version: String,
    #[serde(default = "one")]
    revision: u64,
    source_task_id: String,
    delivery_owner_task_id: String,
    requirements: Vec<Requirement>,
    #[serde(default)]
    grants: Vec<Grant>,
}

fn bounded(text: &str, max: usize) -> bool {
    !text.is_empty() && text.chars().count() <= max
}

fn normalize_scope(mut scope: Scope) -> Result<Value, Rejection> {
    let invalid_scope = || {
        Rejection::Invalid(invalid(
            "data",
            "value_error",
            "Invalid Task execution scope",
        ))
    };
    scope.source_task_id = uuid(&scope.source_task_id).ok_or_else(invalid_scope)?;
    scope.delivery_owner_task_id = uuid(&scope.delivery_owner_task_id).ok_or_else(invalid_scope)?;
    if scope.schema_version != version()
        || scope.revision == 0
        || scope.requirements.is_empty()
        || scope.requirements.len() > 100
        || scope.grants.len() > 1_000
        || scope.requirements.iter().any(|r| {
            !bounded(&r.key, 100)
                || !bounded(&r.instruction, 100_000)
                || !bounded(&r.source_reference, 2_000)
        })
        || scope.grants.iter().any(|g| {
            !bounded(&g.target, 2_000)
                || !bounded(&g.capability, 100)
                || !bounded(&g.requirement_key, 100)
                || !bounded(&g.source_reference, 2_000)
        })
    {
        return Err(invalid_scope());
    }
    serde_json::to_value(scope).map_err(|_| invalid_scope())
}

fn inherit_scope(raw: &Value) -> Result<Value, Rejection> {
    let scope = serde_json::from_value(raw.clone()).map_err(|_| {
        Rejection::Invalid(invalid(
            "data",
            "value_error",
            "Invalid inherited Task execution scope",
        ))
    })?;
    normalize_scope(scope)
}

fn root_scope(id: &str, objective: &str, room: Option<&str>) -> Result<Value, Rejection> {
    let reference = format!("galaris://task/{id}");
    let instruction = if objective.is_empty() {
        "Complete the admitted task."
    } else {
        objective
    };
    let grant = |target, capability: &str| Grant {
        target,
        capability: capability.into(),
        requirement_key: "demand".into(),
        source_reference: reference.clone(),
    };
    let mut grants: Vec<_> = literal_targets(objective)
        .into_iter()
        .map(|target| grant(target, "*"))
        .collect();
    if let Some(room) = room.filter(|room| !room.is_empty()) {
        grants.push(grant(format!("messenger://room/{room}"), "messenger.send"));
    }
    normalize_scope(Scope {
        schema_version: version(),
        revision: 1,
        source_task_id: id.into(),
        delivery_owner_task_id: id.into(),
        requirements: vec![Requirement {
            key: "demand".into(),
            instruction: instruction.into(),
            source_reference: reference,
        }],
        grants,
    })
}

// The versioned rich-text serializer emits only these escapes. Decode once,
// then recover the literal URI matches admitted by the historical scope rule.
fn literal_targets(html: &str) -> BTreeSet<String> {
    static URI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"[a-z][a-z0-9+.-]*://[^\s\x1c-\x1f<>"']{1,1900}"#)
            .expect("static Task scope URI pattern")
    });
    let decoded = html
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&nbsp;", "\u{a0}")
        .replace("&amp;", "&");
    URI.find_iter(&decoded)
        .map(|uri| uri.as_str().to_owned())
        .collect()
}
