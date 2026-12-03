//! Read the human Document library from the same live policy as the detail.
//! The caller owns a repeatable, read-only snapshot and resolves Agent scope.

use galaris_database::{Error, PgConnection, Row, query};
use galaris_editorial::casefold;
use galaris_storage::legacy_read::native_resource_id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::standalone_read::{PUBLIC_DOCUMENT_METADATA, with_public_access};

#[derive(Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Classification {
    #[default]
    All,
    Classified,
    Unclassified,
    Root,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum OwnerKind {
    Agent,
    User,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Sort {
    Position,
    #[default]
    Title,
    CreatedAt,
    UpdatedAt,
    DocumentFormat,
}

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Filters {
    query: String,
    keyword: Option<String>,
    document_ids: Option<Vec<String>>,
    topic_id: Option<String>,
    topic_classification: Classification,
    agent_classification: Classification,
    without_keywords: bool,
    document_format: Option<String>,
    limit: i32,
    offset: i64,
    tag_id: Option<String>,
    parent_document_id: Option<String>,
    include_descendants: bool,
    include_owners: bool,
    include_keywords: bool,
    include_tree_ranges: bool,
    tree_range_size: Option<i64>,
    classification: Classification,
    owner_kind: Option<OwnerKind>,
    owner: Option<i64>,
    created_from: Option<String>,
    created_until: Option<String>,
    updated_from: Option<String>,
    updated_until: Option<String>,
    sort_by: Sort,
    sort_desc: bool,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            query: String::new(),
            keyword: None,
            document_ids: None,
            topic_id: None,
            topic_classification: Classification::All,
            agent_classification: Classification::All,
            without_keywords: false,
            document_format: None,
            limit: 50,
            offset: 0,
            tag_id: None,
            parent_document_id: None,
            include_descendants: true,
            include_owners: false,
            include_keywords: true,
            include_tree_ranges: false,
            tree_range_size: None,
            classification: Classification::All,
            owner_kind: None,
            owner: None,
            created_from: None,
            created_until: None,
            updated_from: None,
            updated_until: None,
            sort_by: Sort::Title,
            sort_desc: false,
        }
    }
}

fn trim_python(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

fn timezone(value: &str) -> bool {
    // PostgreSQL checks the full calendar value below. Reject date-only,
    // local-time and named-zone shortcuts that would depend on server settings.
    let Some(time) = value.get(10..) else {
        return false;
    };
    time.ends_with(['Z', 'z'])
        || time.rfind(['+', '-']).is_some_and(|at| {
            let zone = &time[at + 1..];
            (zone.len() == 4 && zone.bytes().all(|n| n.is_ascii_digit()))
                || (zone.len() == 5
                    && zone.as_bytes()[2] == b':'
                    && zone
                        .bytes()
                        .enumerate()
                        .all(|(i, n)| i == 2 || n.is_ascii_digit()))
        })
}

impl Filters {
    pub fn from_json(bytes: &[u8]) -> Result<Self, &'static str> {
        let mut input: Self =
            serde_json::from_slice(bytes).map_err(|_| "Invalid document library filters")?;
        if input.query.chars().count() > 4_000
            || input
                .keyword
                .as_ref()
                .is_some_and(|value| value.chars().count() > 100)
            || input
                .document_ids
                .as_ref()
                .is_some_and(|ids| ids.len() > 500)
            || !(1..=500).contains(&input.limit)
            || input.offset < 0
            || input.tree_range_size.is_some_and(|n| n < 100)
            || input.owner.is_some_and(|n| n <= 0)
            || input.topic_classification == Classification::Root
            || input.agent_classification == Classification::Root
            || [
                input.query.as_str(),
                input.keyword.as_deref().unwrap_or_default(),
                input.document_format.as_deref().unwrap_or_default(),
            ]
            .iter()
            .any(|text| text.contains('\0'))
        {
            return Err("Invalid document library filters");
        }
        if input.tag_id.is_some() && input.parent_document_id.is_some() {
            return Err("Choose either a folder or a document parent");
        }
        if input.owner.is_some() && input.owner_kind.is_none() {
            return Err("An owner requires its kind");
        }
        for value in [
            &input.created_from,
            &input.created_until,
            &input.updated_from,
            &input.updated_until,
        ]
        .into_iter()
        .flatten()
        {
            if !timezone(value) {
                return Err("Date filters require a timezone");
            }
        }
        for id in [
            &mut input.topic_id,
            &mut input.tag_id,
            &mut input.parent_document_id,
        ]
        .into_iter()
        .flatten()
        .chain(input.document_ids.iter_mut().flatten())
        {
            *id = native_resource_id(id).map_err(|_| "Invalid document library identifier")?;
        }
        input.query = input.query.trim_matches(trim_python).into();
        input.keyword = input
            .keyword
            .map(|value| value.trim_matches(trim_python).into());
        Ok(input)
    }
}

pub enum Rejection {
    Invalid(&'static str),
    MissingTag,
    MissingParent,
}

/// No content, document revisions or summaries are read to build the list.
pub async fn browse(
    db: &mut PgConnection,
    user: i32,
    agents: Option<&[i32]>,
    request: Filters,
) -> Result<Result<Value, Rejection>, Error> {
    // Prevent expensive interactive ACL/recursive queries from triggering JIT.
    query("SET LOCAL jit = off").execute(&mut *db).await?;
    let column = match request.sort_by {
        Sort::Position => "position",
        Sort::Title => "title_key",
        Sort::CreatedAt => "created_at",
        Sort::UpdatedAt => "updated_at",
        Sort::DocumentFormat => "document_format",
    };
    let direction = if request.sort_desc { "DESC" } else { "ASC" };
    let parameters = serde_json::to_value(&request)
        .map_err(|_| Error::Protocol("Unable to encode Document library filters".into()))?;
    // Substitutions contain only fixed SQL identifiers/constants, never client text.
    let sql = LIBRARY
        .replace("__ORDER__", &format!("{column} {direction}, title_key, id"))
        .replace("__METADATA__", PUBLIC_DOCUMENT_METADATA);
    let row = query(&sql)
        .bind(user)
        .bind(agents)
        .bind(parameters)
        .fetch_one(db)
        .await?;
    if row.try_get::<bool, _>("invalid_date")? {
        return Ok(Err(Rejection::Invalid("Invalid date interval")));
    }
    if row.try_get::<bool, _>("missing_tag")? {
        return Ok(Err(Rejection::MissingTag));
    }
    if row.try_get::<bool, _>("missing_parent")? {
        return Ok(Err(Rejection::MissingParent));
    }
    let total: i64 = row.try_get("total")?;
    let mut owners = json_array(row.try_get("owners")?)?;
    owners.sort_by_cached_key(|owner| {
        (
            casefold(owner["label"].as_str().unwrap_or_default()),
            owner["kind"].as_str().unwrap_or_default().to_owned(),
            owner["id"].as_i64().unwrap_or_default(),
        )
    });
    let mut keywords: Vec<String> = row.try_get("keywords")?;
    keywords.sort_by_cached_key(|keyword| casefold(keyword));
    let mut entries = json_array(row.try_get("entries")?)?;
    for entry in &mut entries {
        let write = entry["user_access"]["can_write"].as_bool() == Some(true)
            || entry["writable_agent_ids"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty());
        entry["item"] = with_public_access(entry["item"].take(), true, write);
    }
    let has_more = request.offset.saturating_add(entries.len() as i64) < total;
    Ok(Ok(json!({
        "owners": owners, "query": request.query, "entries": entries, "keywords": keywords,
        "total": total, "has_more": has_more,
        "tree_ranges": row.try_get::<Value, _>("tree_ranges")?,
    })))
}

fn json_array(value: Value) -> Result<Vec<Value>, Error> {
    match value {
        Value::Array(values) => Ok(values),
        _ => Err(Error::Protocol(
            "Invalid Document library projection".into(),
        )),
    }
}

const LIBRARY: &str = r#"
WITH RECURSIVE arguments AS MATERIALIZED (
    SELECT f.*,
           CASE WHEN pg_input_is_valid(created_from, 'timestamptz') THEN created_from::timestamptz END AS since_created,
           CASE WHEN pg_input_is_valid(created_until, 'timestamptz') THEN created_until::timestamptz END AS until_created,
           CASE WHEN pg_input_is_valid(updated_from, 'timestamptz') THEN updated_from::timestamptz END AS since_updated,
           CASE WHEN pg_input_is_valid(updated_until, 'timestamptz') THEN updated_until::timestamptz END AS until_updated
    FROM jsonb_to_record($3::jsonb) AS f(query text, keyword text, document_ids uuid[], topic_id uuid,
        topic_classification text, agent_classification text, without_keywords bool, document_format text,
        "limit" int, "offset" bigint, tag_id uuid, parent_document_id uuid, include_descendants bool,
        include_owners bool, include_keywords bool, include_tree_ranges bool, tree_range_size bigint,
        classification text, owner_kind text, owner bigint,
        created_from text, created_until text, updated_from text, updated_until text)
), agents AS MATERIALIZED (
    SELECT id FROM public.agents WHERE deleted_at IS NULL AND ($2::int[] IS NULL OR id=ANY($2))
), actor_teams AS MATERIALIZED (
    SELECT m.team_id, m.agent_id FROM public.agent_teams m JOIN agents a ON a.id=m.agent_id
    JOIN public.agent_groups t ON t.id=m.team_id AND t.deleted_at IS NULL
    UNION ALL
    SELECT m.team_id, NULL::int FROM public.team_users m
    JOIN public.agent_groups t ON t.id=m.team_id AND t.deleted_at IS NULL WHERE m.user_id=$1
), scope_teams AS MATERIALIZED (
    SELECT team_id, bool_or(agent_id IS NULL) AS human, bool_or(agent_id IS NOT NULL) AS agent
    FROM actor_teams GROUP BY team_id
), docs AS MATERIALIZED (
    SELECT d.id, d.owner_user_id, d.owner_agent_id, d.share_id, s.global_access, s.group_access, d.read_only
    FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
    WHERE d.deleted_at IS NULL AND s.deleted_at IS NULL AND s.resource_kind='document'
      AND d.document_format NOT IN ('dataset','process')
      AND (d.valid_from IS NULL OR d.valid_from<=statement_timestamp())
      AND (d.valid_until IS NULL OR d.valid_until>statement_timestamp())
), team_entitlements AS MATERIALIZED (
    SELECT d.id, t.team_id, t.human, t.agent, g.can_write
    FROM docs d JOIN public.share_grants g ON g.share_id=d.share_id JOIN scope_teams t ON t.team_id=g.team_id
    UNION ALL
    SELECT d.id, t.team_id, t.human, t.agent, d.group_access=2
    FROM docs d JOIN public.team_users m ON m.user_id=d.owner_user_id JOIN scope_teams t ON t.team_id=m.team_id
    WHERE d.group_access>0
    UNION ALL
    SELECT d.id, t.team_id, t.human, t.agent, d.group_access=2
    FROM docs d JOIN public.agent_teams m ON m.agent_id=d.owner_agent_id JOIN scope_teams t ON t.team_id=m.team_id
    WHERE d.group_access>0
), team_access AS MATERIALIZED (
    SELECT id, bool_or(human) AS human_read, bool_or(human AND can_write) AS human_write,
           bool_or(agent) AS agent_read FROM team_entitlements GROUP BY id
), access AS (
    SELECT d.id,
           coalesce(d.owner_user_id=$1,false) OR d.global_access>0 OR h.can_write IS NOT NULL
               OR coalesce(t.human_read,false) AS human_read,
           NOT d.read_only AND (coalesce(d.owner_user_id=$1,false) OR d.global_access=2
               OR coalesce(h.can_write,false) OR coalesce(t.human_write,false)) AS human_write,
           (d.global_access>0 AND EXISTS (SELECT FROM agents))
               OR EXISTS (SELECT FROM agents a WHERE a.id=d.owner_agent_id)
               OR EXISTS (SELECT FROM public.share_grants g JOIN agents a ON a.id=g.agent_id WHERE g.share_id=d.share_id)
               OR coalesce(t.agent_read,false) AS agent_read
    FROM docs d LEFT JOIN team_access t USING (id)
    LEFT JOIN public.share_grants h ON h.share_id=d.share_id AND h.user_id=$1
), visible AS MATERIALIZED (
    SELECT id, human_read, human_write FROM access WHERE human_read OR agent_read
), my_tags AS MATERIALIZED (
    SELECT t.id, t.parent_id, t.name, t.icon, t.position, t.memory_item_id
    FROM public.document_tags t WHERE t.user_id=$1 AND t.deleted_at IS NULL
), my_nesting AS MATERIALIZED (
    SELECT n.document_id, n.parent_document_id, n.position FROM public.document_nesting n
    JOIN visible v ON v.id=n.parent_document_id WHERE n.user_id=$1
), tag_scope(id) AS (
    SELECT t.id FROM my_tags t JOIN arguments f ON f.tag_id=t.id
    UNION
    SELECT t.id FROM tag_scope p JOIN my_tags t ON t.parent_id=p.id CROSS JOIN arguments f
    WHERE f.include_descendants
), branch_seeds(id) AS (
    SELECT a.document_id FROM public.document_tag_assignments a JOIN tag_scope t ON t.id=a.tag_id
    JOIN visible v ON v.id=a.document_id
    UNION
    SELECT n.document_id FROM my_nesting n JOIN arguments f ON f.parent_document_id=n.parent_document_id
    JOIN visible v ON v.id=n.document_id
), branch(id) AS (
    SELECT id FROM branch_seeds
    UNION
    SELECT n.document_id FROM branch b JOIN my_nesting n ON n.parent_document_id=b.id
    JOIN visible v ON v.id=n.document_id CROSS JOIN arguments f WHERE f.include_descendants
), filtered AS MATERIALIZED (
    SELECT d.id, d.title, lower(d.title) AS title_key, d.document_format, d.created_at,
           coalesce(d.updated_at,d.created_at) AS updated_at,
           CASE WHEN f.parent_document_id IS NOT NULL THEN coalesce(n.position,0)
                WHEN f.tag_id IS NOT NULL THEN coalesce(ta.position,0)
                ELSE coalesce(p.position,0) END AS position
    FROM visible v JOIN public.documents d USING (id) CROSS JOIN arguments f
    LEFT JOIN my_nesting n ON n.document_id=d.id
    LEFT JOIN public.document_list_positions p ON p.document_id=d.id AND p.user_id=$1
    LEFT JOIN public.document_tag_assignments ta ON ta.document_id=d.id AND ta.tag_id=f.tag_id
    CROSS JOIN LATERAL (SELECT EXISTS (
        SELECT FROM public.document_tag_assignments a JOIN my_tags t ON t.id=a.tag_id WHERE a.document_id=d.id
    ) AS tagged) t
    WHERE (f.document_ids IS NULL OR d.id=ANY(f.document_ids))
      AND (f.topic_id IS NULL OR d.topic_id=f.topic_id)
      AND (f.topic_classification='all' OR (d.topic_id IS NULL)=(f.topic_classification='unclassified'))
      AND (f.agent_classification='all' OR (d.owner_agent_id IS NULL)=(f.agent_classification='unclassified'))
      AND (NOT f.without_keywords OR jsonb_array_length(d.keywords)=0)
      AND (f.document_format IS NULL OR d.document_format=f.document_format)
      AND (f.keyword IS NULL OR f.keyword='' OR d.keywords@>jsonb_build_array(f.keyword))
      AND (f.query='' OR d.search_vector @@ websearch_to_tsquery('simple',f.query)
           OR d.title ILIKE '%'||f.query||'%' OR d.search_text ILIKE '%'||f.query||'%')
      AND (f.owner_kind IS NULL OR CASE WHEN f.owner_kind='agent' THEN d.owner_agent_id IS NOT NULL
             AND (f.owner IS NULL OR d.owner_agent_id=f.owner) ELSE d.owner_user_id IS NOT NULL
             AND (f.owner IS NULL OR d.owner_user_id=f.owner) END)
      AND (f.since_created IS NULL OR d.created_at>=f.since_created)
      AND (f.until_created IS NULL OR d.created_at<f.until_created)
      AND (f.since_updated IS NULL OR coalesce(d.updated_at,d.created_at)>=f.since_updated)
      AND (f.until_updated IS NULL OR coalesce(d.updated_at,d.created_at)<f.until_updated)
      AND (f.tag_id IS NULL AND f.parent_document_id IS NULL OR EXISTS (SELECT FROM branch b WHERE b.id=d.id))
      AND CASE f.classification
          WHEN 'root' THEN coalesce(p.at_root,false) AND NOT t.tagged AND n.document_id IS NULL
          WHEN 'classified' THEN f.tag_id IS NOT NULL OR f.parent_document_id IS NOT NULL
                OR coalesce(p.at_root,false) OR t.tagged OR n.document_id IS NOT NULL
          WHEN 'unclassified' THEN NOT coalesce(p.at_root,false) AND NOT t.tagged AND n.document_id IS NULL
          ELSE true END
), summary AS MATERIALIZED (SELECT count(*) AS total FROM filtered), page AS MATERIALIZED (
    SELECT * FROM filtered ORDER BY __ORDER__
    LIMIT (SELECT "limit" FROM arguments) OFFSET (SELECT "offset" FROM arguments)
), page_grants AS (
    SELECT p.id, a.id AS agent_id, d.owner_agent_id=a.id OR d.global_access=2 AS can_write
    FROM page p JOIN docs d USING (id) JOIN agents a ON d.global_access>0 OR d.owner_agent_id=a.id
    UNION ALL
    SELECT p.id, a.id, g.can_write FROM page p JOIN docs d USING (id)
    JOIN public.share_grants g ON g.share_id=d.share_id JOIN agents a ON a.id=g.agent_id
    UNION ALL
    SELECT p.id, m.agent_id, t.can_write FROM page p JOIN team_entitlements t USING (id)
    JOIN actor_teams m ON m.team_id=t.team_id WHERE m.agent_id IS NOT NULL
), agent_rights AS (
    SELECT id, agent_id, bool_or(can_write) AS can_write FROM page_grants GROUP BY id,agent_id
), page_agents AS (
    SELECT id, array_agg(agent_id ORDER BY agent_id) AS readers,
           array_agg(agent_id ORDER BY agent_id) FILTER (WHERE can_write) AS writers
    FROM agent_rights GROUP BY id
), output AS (
    SELECT p.*, jsonb_build_object(
        'parent_document_id', n.parent_document_id,
        'children_count', (SELECT count(*) FROM my_nesting c JOIN visible v ON v.id=c.document_id WHERE c.parent_document_id=d.id),
        'position', p.position,
        'tags', coalesce((SELECT jsonb_agg(to_jsonb(t) ORDER BY lower(t.name),t.id)
                    FROM public.document_tag_assignments a JOIN my_tags t ON t.id=a.tag_id
                    WHERE a.document_id=d.id), '[]'::jsonb),
        'owner_label', CASE WHEN d.owner_agent_id IS NOT NULL THEN coalesce(nullif(trim(concat(a.first_name,' ',a.last_name)),''),a.code,'')
                     ELSE coalesce(nullif(u.display_name,''),u.email,'') END,
        'item', (__METADATA__) || jsonb_build_object(
            'grants', coalesce((SELECT jsonb_agg(jsonb_build_object('agent_id',g.agent_id,'can_write',g.can_write) ORDER BY g.agent_id)
             FROM public.share_grants g WHERE g.share_id=d.share_id AND g.agent_id IS NOT NULL), '[]'::jsonb)),
        'user_access', jsonb_build_object('can_read',v.human_read,'can_write',v.human_write),
        'agent_ids', coalesce(r.readers,'{}'::int[]),
        'writable_agent_ids', CASE WHEN d.read_only THEN '{}'::int[] ELSE coalesce(r.writers,'{}'::int[]) END
    ) AS entry FROM page p JOIN visible v USING (id) JOIN public.documents d USING (id)
    JOIN public.share_configs s ON s.id=d.share_id LEFT JOIN page_agents r ON r.id=p.id
    LEFT JOIN my_nesting n ON n.document_id=d.id LEFT JOIN public.agents a ON a.id=d.owner_agent_id AND a.deleted_at IS NULL
    LEFT JOIN public.users u ON u.id=d.owner_user_id
), owner_choices AS (
    SELECT DISTINCT 'agent' AS kind, a.id, coalesce(nullif(trim(concat(a.first_name,' ',a.last_name)),''),a.code) AS label,
           a.avatar IS NOT NULL AS has_avatar, NULL::text AS avatar_url, false AS is_current_user
    FROM arguments f JOIN visible v ON f.include_owners JOIN public.documents d USING (id)
    JOIN public.agents a ON a.id=d.owner_agent_id AND a.deleted_at IS NULL
    UNION ALL
    SELECT 'user', u.id, coalesce(nullif(u.display_name,''),u.email), false,
           CASE WHEN u.avatar_key IS NOT NULL AND u.avatar_mime_type IS NOT NULL THEN '/api/auth/avatars/'||u.avatar_key END,
           u.id=$1
    FROM arguments f JOIN public.users u ON f.include_owners
    WHERE u.id=$1 OR EXISTS (SELECT FROM visible v JOIN public.documents d USING (id) WHERE d.owner_user_id=u.id)
), range_bounds AS (
    SELECT f."offset" AS start, least(s.total::numeric, f."offset"::numeric+coalesce(f.tree_range_size,s.total)::numeric)::bigint AS finish
    FROM arguments f CROSS JOIN summary s WHERE f.include_tree_ranges
), range_sizes AS (
    SELECT start, finish, power(100::numeric, greatest(1, ceil(log(100::numeric, greatest(finish-start,1)::numeric))-1))::bigint AS size
    FROM range_bounds WHERE finish > start AND finish-start>100
), ranked AS (
    SELECT title, row_number() OVER (ORDER BY __ORDER__)-1 AS rank FROM filtered WHERE EXISTS (SELECT FROM range_sizes)
), endpoints AS (
    SELECT s.start+(r.rank-s.start)/s.size*s.size AS "offset", s.size,
           max(r.title) FILTER (WHERE (r.rank-s.start)%s.size=0) AS first_title,
           max(r.title) FILTER (WHERE (r.rank-s.start+1)%s.size=0 OR r.rank=s.finish-1) AS last_title
    FROM range_sizes s JOIN ranked r ON r.rank>=s.start AND r.rank<s.finish
    WHERE (r.rank-s.start)%s.size=0 OR (r.rank-s.start+1)%s.size=0 OR r.rank=s.finish-1
    GROUP BY 1,2
)
SELECT (f.created_from IS NOT NULL AND f.since_created IS NULL)
    OR (f.created_until IS NOT NULL AND f.until_created IS NULL)
    OR (f.updated_from IS NOT NULL AND f.since_updated IS NULL)
    OR (f.updated_until IS NOT NULL AND f.until_updated IS NULL)
    OR coalesce(f.since_created>=f.until_created,false) OR coalesce(f.since_updated>=f.until_updated,false) AS invalid_date,
    f.tag_id IS NOT NULL AND NOT EXISTS (SELECT FROM my_tags t WHERE t.id=f.tag_id) AS missing_tag,
    f.parent_document_id IS NOT NULL AND NOT EXISTS (SELECT FROM visible v WHERE v.id=f.parent_document_id) AS missing_parent,
    s.total,
    coalesce((SELECT jsonb_agg(to_jsonb(o)||jsonb_build_object('subtitle','')) FROM owner_choices o),'[]'::jsonb) AS owners,
    ARRAY(SELECT DISTINCT trim(k) FROM visible v JOIN public.documents d USING (id)
          CROSS JOIN LATERAL jsonb_array_elements_text(d.keywords) AS k WHERE f.include_keywords AND trim(k)<>'') AS keywords,
    coalesce((SELECT jsonb_agg(entry ORDER BY __ORDER__) FROM output),'[]'::jsonb) AS entries,
    coalesce((SELECT jsonb_agg(to_jsonb(e) ORDER BY e."offset") FROM endpoints e),'[]'::jsonb) AS tree_ranges
FROM arguments f CROSS JOIN summary s"#;
