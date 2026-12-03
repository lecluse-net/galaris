//! Initialize published bridge descriptions without rewriting operator prose.

use std::collections::BTreeMap;

use galaris_database::{Row, Settings, query};
use galaris_dbadmin::{
    dataset_merge::{Counts, transactional},
    native_action::sql_diagnostic,
};
use serde::Deserialize;
use serde_json::Value;

pub const KEY: &str = "app.services.bridge_descriptions";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Description {
    overview: String,
    details: String,
}

type Catalogue = BTreeMap<String, Description>;

fn catalogue() -> Result<Catalogue, String> {
    serde_json::from_str(include_str!("descriptions.catalog.json"))
        .map_err(|error| format!("invalid packaged Service description catalogue: {error}"))
}

fn deployed_service(config: &Option<String>) -> Result<Option<String>, String> {
    let Some(config) = config else { return Ok(None); };
    match serde_json::from_str(config).map_err(|_| "invalid Service bridge configuration JSON")? {
        Value::Object(object) => Ok(object.get("service").and_then(Value::as_str)
            .map(|code| if code == "internal" { "chat".into() } else { code.into() })),
        Value::Null | Value::Bool(false) => Ok(None),
        Value::Array(values) if values.is_empty() => Ok(None),
        Value::String(value) if value.is_empty() => Ok(None),
        Value::Number(number) if number.as_f64() == Some(0.0) => Ok(None),
        _ => Err("invalid Service bridge configuration shape".into()),
    }
}

fn joined(entries: &[&Description], overview_only: bool) -> String {
    let mut blocks = Vec::new();
    for entry in entries {
        let value = if overview_only {
            entry.overview.clone()
        } else {
            format!("## Purpose\n\n{}\n\n{}", entry.overview, entry.details)
        };
        if !value.is_empty() && !blocks.contains(&value) {
            blocks.push(value);
        }
    }
    blocks.join("\n\n")
}

fn is_blank(value: &str) -> bool {
    value.chars().all(|c| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
}

pub async fn synchronize(database: &Settings) -> Result<Counts, String> {
    let catalogue = catalogue()?;
    transactional(database, async |tx| {
        let mut last_id = None::<i32>;
        let mut updated = 0;
        loop {
            let rows = query(
                "SELECT id, description, messenger_config::text, file_share_config::text
                 FROM public.services WHERE ($1::integer IS NULL OR id > $1)
                   AND (messenger_config IS NOT NULL OR file_share_config IS NOT NULL)
                 ORDER BY id LIMIT 100 FOR NO KEY UPDATE",
            ).bind(last_id).fetch_all(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "read Service bridge description candidates", &error))?;
            if rows.is_empty() {
                return Ok(Counts::from_writes(0, updated));
            }
            let decode = |e| sql_diagnostic(database, "decode Service bridge description candidate", &e);
            for row in rows {
                let id: i32 = row.try_get("id").map_err(decode)?;
                let text: String = row.try_get("description").map_err(decode)?;
                let mut entries = Vec::new();
                for field in ["messenger_config", "file_share_config"] {
                    if let Some(code) = deployed_service(&row.try_get(field).map_err(decode)?)
                        .map_err(|error| format!("{error} for Service {id}"))?
                        && let Some(entry) = catalogue.get(&code)
                    {
                        entries.push(entry);
                    }
                }
                if !entries.is_empty() && (is_blank(&text) || text == joined(&entries, true)) {
                    let desired = joined(&entries, false);
                    if text != desired {
                        query("UPDATE public.services SET description = $2, updated_at = clock_timestamp() WHERE id = $1")
                            .bind(id).bind(desired).execute(&mut **tx).await
                            .map_err(|error| sql_diagnostic(database, "write Service bridge description", &error))?;
                        updated += 1;
                    }
                }
                last_id = Some(id);
            }
        }
    }).await
}
