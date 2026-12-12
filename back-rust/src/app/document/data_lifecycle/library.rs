use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::*;

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Classification {
    #[default]
    All,
    Unclassified,
    Classified,
    Root,
}

impl Classification {
    fn code(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Unclassified => "unclassified",
            Self::Classified => "classified",
            Self::Root => "root",
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum OwnerKind {
    Agent,
    User,
}

impl OwnerKind {
    fn is_agent(self) -> bool {
        matches!(self, Self::Agent)
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Sort {
    Position,
    Title,
    CreatedAt,
    #[default]
    UpdatedAt,
}

#[derive(Deserialize)]
#[serde(default)]
pub(crate) struct Library {
    page: i64,
    page_size: i64,
    q: String,
    tag_id: Option<Uuid>,
    owner_agent_id: Option<i32>,
    classification: Classification,
    keyword: Option<String>,
    owner_kind: Option<OwnerKind>,
    owner: Option<i32>,
    created_from: Option<DateTime<Utc>>,
    created_until: Option<DateTime<Utc>>,
    updated_from: Option<DateTime<Utc>>,
    updated_until: Option<DateTime<Utc>>,
    sort_by: Sort,
    #[serde(deserialize_with = "query_bool")]
    sort_desc: bool,
}

pub(crate) fn query_bool<'de, D: serde::Deserializer<'de>>(input: D) -> Result<bool, D::Error> {
    match String::deserialize(input)?.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" | "t" | "y" => Ok(true),
        "false" | "0" | "no" | "off" | "f" | "n" => Ok(false),
        _ => Err(serde::de::Error::custom("Invalid Dataset query parameter")),
    }
}

impl Default for Library {
    fn default() -> Self {
        Self {
            page: 1,
            page_size: 50,
            q: String::new(),
            tag_id: None,
            owner_agent_id: None,
            classification: Classification::All,
            keyword: None,
            owner_kind: None,
            owner: None,
            created_from: None,
            created_until: None,
            updated_from: None,
            updated_until: None,
            sort_by: Sort::UpdatedAt,
            sort_desc: true,
        }
    }
}

pub(crate) async fn list(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    input: Library,
) -> Result<Value, ApiError> {
    let mut tx = transaction(state, actor, headers, false).await?;
    let offset = checked_page(input.page, input.page_size)?;
    if input.q.chars().count() > 500
        || input.q.contains('\0')
        || input
            .keyword
            .as_ref()
            .is_some_and(|word| word.chars().count() > 200 || word.contains('\0'))
        || input.owner_agent_id.is_some_and(|id| id < 1)
        || input.owner.is_some_and(|id| id < 1)
    {
        return Err(invalid("Invalid Dataset library filter"));
    }
    for (from, until) in [
        (input.created_from, input.created_until),
        (input.updated_from, input.updated_until),
    ] {
        if from.zip(until).is_some_and(|(from, until)| from >= until) {
            return Err(invalid("Date interval is empty"));
        }
    }
    if let Some(tag) = input.tag_id {
        let own_tag: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.dataset_tags WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL)",
        )
        .bind(tag)
        .bind(actor.user.id)
        .fetch_one(&mut *tx)
        .await?;
        if !own_tag {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "Personal Dataset tag not found",
            ));
        }
    }
    let global_agents = authorize::check_any_in(&mut *tx, actor, &["AGENT_MANAGE_ALL"]).await?;
    let admin = authorize::check_any_in(&mut *tx, actor, ADMIN).await?;
    // Only closed enum branches become SQL. Filter values are always bound.
    let sort = match input.sort_by {
        Sort::Position => "position",
        Sort::Title => "folded_title",
        Sort::CreatedAt => "created_at",
        Sort::UpdatedAt => "effective_update",
    };
    let direction = if input.sort_desc { "DESC" } else { "ASC" };
    let sql = include_str!("library.sql")
        .replace(
            "/* live document ACL */",
            &super::super::live_acl::candidate_subquery(),
        )
        .replace(
            "/* ordering */",
            &format!("{sort} {direction} NULLS LAST, id"),
        );
    let (total, items): (i64, Value) = sqlx::query_as(&sql)
        .bind(input.tag_id)
        .bind(actor.user.id)
        .bind(None::<i32>)
        .bind(false) // this catalogue cannot contain a Process
        .bind(global_agents)
        .bind(true)
        .bind(admin)
        .bind(input.q.trim())
        .bind(input.classification.code())
        .bind(input.keyword.filter(|word| !word.is_empty()))
        .bind(input.owner_kind.map(OwnerKind::is_agent))
        .bind(input.owner)
        .bind(input.owner_agent_id)
        .bind(input.created_from)
        .bind(input.created_until)
        .bind(input.updated_from)
        .bind(input.updated_until)
        .bind(input.page_size)
        .bind(offset)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(json!({"total": total, "items": items}))
}
