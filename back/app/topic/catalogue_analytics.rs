//! Topic's paginated catalogue and the attribution of its activity.

use std::collections::{BTreeSet, HashMap, HashSet};

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde::Serialize;
use serde_json::Value;

pub const ACCESS: &[&str] = &["TOPIC_ACCESS", "TOPIC_EDIT"];

pub struct Filter {
    pub skip: i64,
    pub limit: i32,
    pub search: Option<String>,
    pub month: Option<MonthSelection>,
}

pub struct MonthSelection {
    pub label: String,
    pub year: i32,
    pub month: i32,
}

#[derive(Serialize)]
struct Topic {
    id: String,
    revision: i32,
    title: String,
    description: String,
    keywords: Vec<String>,
    memory_item_id: Option<String>,
    created_at: String,
    updated_at: Option<String>,
}

#[derive(Default, Serialize)]
struct Usage {
    inference_cost: f64,
    llm_calls: i64,
}

#[derive(Default, Serialize)]
struct Participants {
    agents: Vec<RelatedName>,
    users: Vec<RelatedContact>,
    teams: Vec<RelatedName>,
}

#[derive(Serialize)]
struct RelatedName {
    id: i32,
    name: String,
}

#[derive(Serialize)]
struct RelatedContact {
    id: String,
    display_name: String,
    user_id: String,
}

#[derive(Serialize)]
struct Document {
    id: String,
    title: String,
    filename: Option<String>,
}

#[derive(Serialize)]
struct Dataset {
    id: String,
    title: String,
}

#[derive(Serialize)]
struct TopicWithUsage {
    #[serde(flatten)]
    topic: Topic,
    #[serde(flatten)]
    usage: Usage,
    #[serde(flatten)]
    participants: Participants,
    documents: Vec<Document>,
    datasets: Vec<Dataset>,
}

#[derive(Serialize)]
pub struct Page {
    items: Vec<TopicWithUsage>,
    total: i64,
    month: String,
    available_months: Vec<String>,
}

/// This intermediate result cannot be sent to a client. Composition supplies
/// the three resource reads with their own ACLs before constructing a Page.
pub struct Draft {
    topics: Vec<Topic>,
    total: i64,
    month: String,
    available_months: Vec<String>,
    usage: HashMap<String, Usage>,
    participants: HashMap<String, Participants>,
}

pub type DocumentRow = (String, String, String, Option<String>);
pub type DatasetRow = (String, String, String);

impl Draft {
    pub fn topic_ids(&self) -> impl Iterator<Item = &str> {
        self.topics.iter().map(|topic| topic.id.as_str())
    }

    pub fn projection_ids(&self) -> impl Iterator<Item = &str> {
        self.topics.iter().filter_map(|topic| topic.memory_item_id.as_deref())
    }

    pub fn with_resources(
        mut self, linked: Vec<DocumentRow>, direct: Vec<DocumentRow>, datasets: Vec<DatasetRow>,
    ) -> Page {
        let by_projection: HashMap<_, _> = self.topics.iter().filter_map(|topic|
            Some((topic.memory_item_id.as_deref()?, topic.id.as_str()))
        ).collect();
        let mut documents: HashMap<String, Vec<Document>> = HashMap::new();
        let mut document_ids: HashMap<String, HashSet<String>> = HashMap::new();
        for (projection, id, title, filename) in linked {
            if let Some(&topic) = by_projection.get(projection.as_str()) {
                document_ids.entry(topic.into()).or_default().insert(id.clone());
                documents.entry(topic.into()).or_default().push(Document { id, title, filename });
            }
        }
        for (topic, id, title, filename) in direct {
            if document_ids.entry(topic.clone()).or_default().insert(id.clone()) {
                documents.entry(topic).or_default().push(Document { id, title, filename });
            }
        }
        let mut by_topic: HashMap<String, Vec<Dataset>> = HashMap::new();
        for (topic, id, title) in datasets {
            by_topic.entry(topic).or_default().push(Dataset { id, title });
        }
        Page {
            total: self.total,
            month: self.month,
            available_months: self.available_months,
            items: self.topics.into_iter().map(|topic| TopicWithUsage {
                usage: self.usage.remove(&topic.id).unwrap_or_default(),
                participants: self.participants.remove(&topic.id).unwrap_or_default(),
                documents: documents.remove(&topic.id).unwrap_or_default(),
                datasets: by_topic.remove(&topic.id).unwrap_or_default(),
                topic,
            }).collect(),
        }
    }
}

fn trim_text(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}'))
}

const COUNT: &str = "
SELECT count(*) FROM public.topics WHERE deleted_at IS NULL
  AND ($1::text IS NULL OR title ILIKE $1 OR description ILIKE $1)";

const TOPICS: &str = "
SELECT id::text,revision,title,description,keywords,memory_item_id::text,
       replace(to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),'.000000Z','Z') AS created_at,
       replace(to_char(updated_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),'.000000Z','Z') AS updated_at
FROM public.topics WHERE deleted_at IS NULL
  AND ($1::text IS NULL OR title ILIKE $1 OR description ILIKE $1)
ORDER BY updated_at DESC NULLS LAST,created_at DESC
OFFSET $2 LIMIT $3";

// Keep local midnight arithmetic separate from UTC comparison. At a repeated
// midnight Python uses the earlier UTC instant (fold=0). At a skipped
// midnight it uses the pre-change offset, giving the later UTC instant.
const CALENDAR: &str = "
WITH settings AS (
    SELECT COALESCE((SELECT name FROM pg_catalog.pg_timezone_names WHERE name=$1), 'UTC') AS zone
), reference AS (
    SELECT zone,date_trunc('month',timezone(zone,transaction_timestamp())) AS current_month
    FROM settings
), selected AS (
    SELECT zone,current_month,COALESCE(make_date($2,$3,1)::timestamp,current_month) AS base FROM reference
), wall AS (
    SELECT selected.*,relative.slot,base+relative.delta AS midnight
    FROM selected CROSS JOIN (VALUES (0,interval '0'),(1,interval '1 month')) relative(slot,delta)
), candidates AS (
    SELECT zone,current_month,slot,midnight,
           (midnight-(timezone(zone,probe.instant)-timezone('UTC',probe.instant))) AT TIME ZONE 'UTC' AS instant
    FROM wall CROSS JOIN LATERAL (VALUES
       ((midnight AT TIME ZONE zone)-interval '48 hours'),
       ((midnight AT TIME ZONE zone)+interval '48 hours')
    ) AS probe(instant)
), bounds AS (
    SELECT zone,current_month,slot,
           COALESCE(min(instant) FILTER (WHERE timezone(zone,instant)=midnight),max(instant)) AS instant
    FROM candidates GROUP BY zone,current_month,slot
), interval_bounds AS (
    SELECT zone,current_month,min(instant) FILTER (WHERE slot=0) AS first,
           min(instant) FILTER (WHERE slot=1) AS after_last
    FROM bounds GROUP BY zone,current_month
)
SELECT zone,to_char(current_month,'YYYY-MM') AS current_month,
       to_char(first AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')||'+00' AS month_start,
       to_char(after_last AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')||'+00' AS month_end,
       first >= '0001-01-01 +00'::timestamptz AND after_last < '10000-01-01 +00'::timestamptz AS representable
FROM interval_bounds";

// The two precedence orders are independent. In particular the Process
// link may still resolve a Topic after the run is archived, and an inactive
// Connection still identifies the agent of a live Room.
const ATTRIBUTION: &str = "
FROM public.llm_calls calls
LEFT JOIN public.tasks task ON task.id=calls.task_id AND task.deleted_at IS NULL
LEFT JOIN public.conversation_rounds direct_round ON direct_round.id=calls.conversation_round_id
LEFT JOIN public.process_runs run ON run.id=calls.process_run_id AND run.deleted_at IS NULL
LEFT JOIN public.tasks process_task ON process_task.id=run.task_id AND process_task.deleted_at IS NULL
LEFT JOIN public.conversation_process_links launch ON launch.process_run_id=calls.process_run_id
LEFT JOIN public.conversation_rounds launch_round ON launch_round.id=launch.round_id
LEFT JOIN public.messenger_rooms room ON $1::integer[] IS NOT NULL AND room.id=direct_round.room_id AND room.deleted_at IS NULL
LEFT JOIN public.connections conn ON conn.id=room.connection_id
CROSS JOIN LATERAL (SELECT
    coalesce(task.topic_id,process_task.topic_id,launch_round.topic_id,direct_round.topic_id) AS topic_id,
    coalesce(calls.agent_id,task.agent_id,conn.agent_id,run.launcher_agent_id) AS agent_id
) AS attributed";

const PARTICIPANTS: &str = "
WITH ids AS (SELECT unnest($1::text[]::uuid[]) AS id),
activity AS (
    SELECT t.topic_id,t.agent_id,t.contact_memory_item_id FROM public.tasks t
    JOIN ids ON ids.id=t.topic_id WHERE t.deleted_at IS NULL
    UNION ALL
    SELECT t.topic_id,t.requester_agent_id,NULL::uuid FROM public.tasks t
    JOIN ids ON ids.id=t.topic_id WHERE t.deleted_at IS NULL AND t.requester_agent_id IS NOT NULL
    UNION ALL
    SELECT r.topic_id,c.agent_id,r.contact_memory_item_id FROM public.conversation_rounds r
    JOIN ids ON ids.id=r.topic_id
    JOIN public.messenger_rooms room ON room.id=r.room_id AND room.deleted_at IS NULL
    JOIN public.connections c ON c.id=room.connection_id
    UNION ALL
    SELECT m.topic_id,c.agent_id,m.contact_memory_item_id FROM public.messenger_messages m
    JOIN ids ON ids.id=m.topic_id JOIN public.connections c ON c.id=m.connection_id
    WHERE m.deleted_at IS NULL
), visible_activity AS (
    SELECT * FROM activity WHERE $2::integer[] IS NULL OR agent_id=ANY($2)
), agent_ids AS (
    SELECT DISTINCT topic_id,agent_id FROM visible_activity WHERE agent_id IS NOT NULL
), agents AS (
    SELECT a.id,a.code,a.first_name,a.last_name,agent_ids.topic_id
    FROM agent_ids JOIN public.agents a ON a.id=agent_ids.agent_id AND a.deleted_at IS NULL
), team_ids AS (
    SELECT DISTINCT agents.topic_id,at.team_id FROM agents JOIN public.agent_teams at ON at.agent_id=agents.id
), contacts AS (
    SELECT DISTINCT activity.topic_id,m.id,m.title AS sort_title,
       CASE WHEN m.node_kind='document' THEN COALESCE(d.title,m.title) ELSE m.title END AS title,
       m.metadata->'display_name' AS name,m.metadata->'user_id' AS external_user
    FROM visible_activity activity JOIN public.memory_items m ON m.id=activity.contact_memory_item_id
    LEFT JOIN public.documents d ON d.id=m.id AND d.deleted_at IS NULL AND m.node_kind='document'
    WHERE m.deleted_at IS NULL AND m.managed_source_kind='messenger_contact'
)
SELECT topic_id::text,'agent' AS kind,
       jsonb_build_array(id,first_name,last_name,code) AS parts,
       row_number() OVER (ORDER BY first_name,last_name,id) AS position
FROM agents
UNION ALL
SELECT topic_id::text,'team',jsonb_build_array(g.id,g.name),
       row_number() OVER (ORDER BY g.\"order\",g.name,g.id)
FROM team_ids JOIN public.agent_groups g ON g.id=team_ids.team_id AND g.deleted_at IS NULL
UNION ALL
SELECT topic_id::text,'contact',jsonb_build_array(id,title,name,external_user),
       row_number() OVER (ORDER BY sort_title,id)
FROM contacts
ORDER BY 1,2,4";

fn invalid_data(message: &str) -> Error {
    Error::Protocol(message.into())
}

// Normally these are strings from the Messenger contact projection. The
// historical catalogue treats missing, false and zero labels as empty.
fn contact_label(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(false) => String::new(),
        Value::String(value) => trim_text(value).into(),
        Value::Bool(true) => "True".into(),
        Value::Number(value) if value.as_f64() == Some(0.0) => String::new(),
        Value::Array(values) if values.is_empty() => String::new(),
        Value::Object(values) if values.is_empty() => String::new(),
        value => value.to_string(),
    }
}

async fn participants(
    db: &mut PgConnection, ids: &[String], agent_scope: Option<&[i32]>,
) -> Result<HashMap<String, Participants>, Error> {
    let rows = query(PARTICIPANTS).bind(ids).bind(agent_scope).fetch_all(db).await?;
    let mut result: HashMap<String, Participants> = HashMap::new();
    for row in rows {
        let item = result.entry(row.try_get("topic_id")?).or_default();
        let value: Value = row.try_get("parts")?;
        let error = |source| Error::Decode(Box::new(source));
        match row.try_get::<&str, _>("kind")? {
            "agent" => {
                let (id, first, last, code): (i32, String, String, String) =
                    serde_json::from_value(value).map_err(error)?;
                let full = format!("{first} {last}");
                let trimmed = trim_text(&full);
                item.agents.push(RelatedName { id, name: if trimmed.is_empty() { code } else { trimmed.into() } });
            }
            "team" => {
                let (id, name) = serde_json::from_value(value).map_err(error)?;
                item.teams.push(RelatedName { id, name });
            }
            "contact" => {
                let (id, title, name, external): (String, String, Value, Value) =
                    serde_json::from_value(value).map_err(error)?;
                let user_id = contact_label(&external);
                let name = contact_label(&name);
                let display_name = if !name.is_empty() { name } else if !user_id.is_empty() { user_id.clone() } else { title };
                item.users.push(RelatedContact { id, display_name, user_id });
            }
            _ => return Err(invalid_data("unknown Topic participant kind")),
        }
    }
    Ok(result)
}

/// Project the live Topic page and the correctly scoped analytics, never any
/// document bytes. The authenticated request supplies the scope and the same
/// read snapshot for the resource owners.
pub async fn read(
    db: &mut PgConnection, filter: Filter, configured_zone: &str, agent_scope: Option<&[i32]>,
) -> Result<Draft, Error> {
    let year = filter.month.as_ref().map(|m| m.year);
    let month = filter.month.as_ref().map(|m| m.month);
    if year == Some(0) || (year, month) == (Some(9999), Some(12)) {
        return Err(invalid_data("Topic month outside supported calendar bounds"));
    }
    let calendar = query(CALENDAR).bind(configured_zone).bind(year).bind(month).fetch_one(&mut *db).await?;
    if !calendar.try_get::<bool, _>("representable")? {
        return Err(invalid_data("Topic month outside supported UTC bounds"));
    }
    let zone: &str = calendar.try_get("zone")?;
    let current: String = calendar.try_get("current_month")?;
    let selected = filter.month.map_or_else(|| current.clone(), |m| m.label);
    let pattern = filter.search.as_deref().map(trim_text).filter(|q| !q.is_empty()).map(|q| format!("%{q}%"));
    let total = query_scalar(COUNT).bind(pattern.as_deref()).fetch_one(&mut *db).await?;
    let rows = query(TOPICS).bind(pattern.as_deref()).bind(filter.skip).bind(i64::from(filter.limit)).fetch_all(&mut *db).await?;
    let topics = rows.iter().map(|row| Ok(Topic {
        id: row.try_get("id")?,
        revision: row.try_get("revision")?,
        title: row.try_get("title")?,
        description: row.try_get("description")?,
        keywords: serde_json::from_value(row.try_get("keywords")?).map_err(|e| Error::Decode(Box::new(e)))?,
        memory_item_id: row.try_get("memory_item_id")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })).collect::<Result<Vec<_>, Error>>()?;

    let mut months = BTreeSet::from([current, selected.clone()]);
    let mut usage = HashMap::new();
    let mut related = HashMap::new();
    if agent_scope.is_none_or(|ids| !ids.is_empty()) {
        let available_sql = format!(
            "SELECT DISTINCT to_char(timezone($2,calls.started_at),'YYYY-MM') {ATTRIBUTION}
             WHERE attributed.topic_id IS NOT NULL AND ($1::integer[] IS NULL OR attributed.agent_id=ANY($1))"
        );
        months.extend(query_scalar::<_, String>(&available_sql)
            .bind(agent_scope).bind(zone).fetch_all(&mut *db).await?);
        if !topics.is_empty() {
            let ids = topics.iter().map(|topic| topic.id.clone()).collect::<Vec<_>>();
            let period_sql = format!(
                "SELECT attributed.topic_id::text AS topic_id, count(*) AS llm_calls,
                        sum(calls.inference_cost) AS inference_cost {ATTRIBUTION}
                 WHERE attributed.topic_id=ANY($2::text[]::uuid[])
                   AND calls.started_at >= $3::text::timestamptz AND calls.started_at < $4::text::timestamptz
                   AND ($1::integer[] IS NULL OR attributed.agent_id=ANY($1))
                 GROUP BY attributed.topic_id"
            );
            let start: &str = calendar.try_get("month_start")?;
            let end: &str = calendar.try_get("month_end")?;
            let rows = query(&period_sql).bind(agent_scope).bind(&ids).bind(start).bind(end).fetch_all(&mut *db).await?;
            for row in rows {
                let inference_cost: f64 = row.try_get("inference_cost")?;
                if !inference_cost.is_finite() || inference_cost < 0.0 {
                    return Err(invalid_data("invalid summed Topic inference cost"));
                }
                usage.insert(row.try_get("topic_id")?, Usage { inference_cost, llm_calls: row.try_get("llm_calls")? });
            }
            related = participants(db, &ids, agent_scope).await?;
        }
    }
    Ok(Draft { topics, total, month: selected, available_months: months.into_iter().rev().collect(), usage, participants: related })
}
