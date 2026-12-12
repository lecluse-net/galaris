//! Translate validated Memory recall filters into a bounded File Share search.
use super::{
    browse::{chronology, excerpt, lexical},
    federated,
};
use crate::{
    app::file_share::index_search,
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::{Value, json};
use std::{cmp::Reverse, collections::HashSet, sync::LazyLock};

fn distributed(query: &str) -> Vec<String> {
    static RAW: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""|\b(?i:or)\b|(?:^|\s)-"#).unwrap());
    static TERM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+(?:[-./][\p{L}\p{N}]+)*").unwrap());
    if RAW.is_match(query) {
        return vec![];
    }
    let mut seen = HashSet::new();
    let words: Vec<_> = TERM
        .find_iter(query)
        .map(|t| t.as_str())
        .filter(|w| seen.insert(*w))
        .take(7)
        .map(str::to_owned)
        .collect();
    if (2..=6).contains(&words.len()) {
        words
    } else {
        vec![]
    }
}

fn zone() -> chrono_tz::Tz {
    std::env::var("TZ")
        .ok()
        .and_then(|s| s.trim().parse::<chrono_tz::Tz>().ok())
        .unwrap_or(chrono_tz::UTC)
}

fn public_item(hit: index_search::Hit, terms: &[String]) -> Value {
    use crate::core::editorial::fragment::{Profile, parse_fragment};
    let body = if hit.html {
        parse_fragment(&hit.excerpt, Profile::RichText, true)
            .and_then(|f| f.visible_text())
            .unwrap_or_else(|_| hit.title.clone())
    } else {
        hit.excerpt
    };
    let mut chronology = chronology::dates::metadata(&hit.title, &Value::Null, None);
    if hit.metadata["media_type"] == "text/vnd.galaris.mail"
        && hit.uri.contains("/indexed/")
        && let Some(sent) = hit.metadata["modified_at"]
            .as_str()
            .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
    {
        chronology["source_date"] = json!(sent.with_timezone(&zone()).date_naive());
        chronology["source_date_origin"] = json!("mail_date");
        chronology["mentioned_year"] = Value::Null;
    }
    let kind = if hit.source_kind == "stored" {
        "file"
    } else {
        &hit.source_kind
    };
    json!({"id":hit.id,"title":hit.title,"excerpt":excerpt::snippet(&body,terms),
        "node_kind":kind,"uri":hit.uri,"source_refs":[hit.uri],"revision":hit.revision,
        "chronology":chronology,"contact_match":hit.matched})
}

pub(super) async fn search(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    input: &Value,
) -> Result<Vec<Value>, ApiError> {
    if !input["target_at"].is_null()
        || !input["memory_role"].is_null()
        || input["exclude_source_managed"] == true
    {
        return Ok(vec![]);
    }
    let agent = input["agent_id"].as_i64().ok_or_else(ApiError::internal)? as i32;
    let limit = input["limit"].as_u64().ok_or_else(ApiError::internal)? as usize;
    let kinds = input["node_kinds"]
        .as_array()
        .ok_or_else(ApiError::internal)?;
    let kinds: Vec<_> = ["document", "work", "file", "stored", "attachment"]
        .into_iter()
        .filter(|k| {
            let name = if *k == "stored" { "file" } else { *k };
            kinds.is_empty() || kinds.iter().any(|v| v == name)
        })
        .collect();
    if kinds.is_empty() {
        return Ok(vec![]);
    }
    let original = input["query"].as_str().unwrap_or("").trim();
    let folded = lexical::fold(original);
    let personal = lexical::personal_subject(&folded);
    let filter =
        |field: &str, fallback: &str| input[field].as_str().or_else(|| input[fallback].as_str());
    let contact = filter("filter_contact_item_id", "contact_item_id");
    let strict = personal
        || input["strict_contact_scope"] == true
        || !input["filter_contact_item_id"].is_null();
    if strict && contact.is_none() {
        return Ok(vec![]);
    }
    let now = Utc::now();
    let mut question = federated::reference_question(original);
    let mut period = chronology::parse(original, now);
    let mut query = original;
    if !personal
        && question.is_none()
        && period.is_none()
        && let Some(semantic) = input["semantic_query"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        query = semantic;
        question = federated::reference_question(query);
        period = chronology::parse(query, now);
    }
    let lookup = if let Some(date) = &period {
        date.lookup.clone()
    } else if personal {
        federated::resource_query_terms(query)
    } else {
        query.to_owned()
    };
    if lookup.is_empty() && period.is_none() && question.is_none() {
        return Ok(vec![]);
    }
    let folded_lookup = lexical::fold(&lookup);
    let tokens = if question.is_none() {
        distributed(&folded_lookup)
    } else {
        vec![]
    };
    let reference = question.as_ref().map(|q| {
        format!(
            r"(?<![[:alnum:]_/-])(?:{})(?![[:alnum:]_/-]|\.[0-9])",
            q.references.join("|")
        )
    });
    let fields = question.as_ref().map(|q| {
        q.fields
            .iter()
            .map(|f| format!("({})", f.replace(' ', " <-> ")))
            .collect::<Vec<_>>()
            .join(" | ")
    });
    static HEALTH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:sang|sanguines?|sanguins?|medicaux|medical|medicales?|blood|lab)\b")
            .unwrap()
    });
    let dimension = period.as_ref().map(|p| match p.dimension {
        chronology::Dimension::Historical => "historical",
        chronology::Dimension::Covered => "covered",
        _ => "written",
    });
    let criteria = json!({"kinds":kinds,"bound":(limit*9).clamp(24,1500),
        "dimension":dimension,"from_date":period.as_ref().and_then(|p|p.start),
        "until_date":period.as_ref().map(|p|p.end),"zone":zone().to_string(),
        "topic_item":filter("filter_topic_item_id","topic_item_id"),
        "keyword":input["keyword"].as_str().filter(|k|!k.is_empty()),
        "contact":contact,"strict_scope":strict,"health":personal && HEALTH.is_match(&folded),
        "dated":period.is_some(),"query":lookup,"lookup":folded_lookup,"tokens":tokens,"reference":reference,"fields":fields});
    let hits = index_search::search(
        state,
        actor,
        headers,
        agent,
        criteria,
        (question.is_none() && period.is_none()).then_some(query),
    )
    .await?;
    let terms = excerpt::terms(&question.map(|q| q.fields.join(" ")).unwrap_or(lookup));
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for hit in hits {
        if !seen.insert(hit.uri.clone()) {
            continue;
        }
        let item = public_item(hit, &terms);
        let date = period.as_ref().and_then(|p| federated::rank_date(p, &item));
        if period.is_some() && date.is_none() {
            continue;
        }
        items.push((date, item));
        if period.is_none() && items.len() == limit {
            break;
        }
    }
    if period.is_some() {
        items.sort_by_key(|(date, item)| Reverse((item["contact_match"] == true, *date)));
    }
    Ok(items
        .into_iter()
        .take(limit)
        .map(|(_, item)| item)
        .collect())
}

#[cfg(test)]
mod tests;
