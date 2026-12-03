//! Convert historical Agent profiles before Atlas retires their format fields.

use std::io::{BufRead, Write};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use galaris_editorial::{
    Format, HistoricalLinkPolicy, MAX_RICH_TEXT_HTML_BYTES, Profile,
    convert_historical_markdown_once, convert_to_html,
};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};

#[cfg(test)]
#[path = "editorial_migration_tests.rs"]
mod tests;

const SOURCE_WINDOW_BYTES: usize = 8 * 1024 * 1024;
const KEY: &str = "app.agent.editorial_html";
const FORMAT_COLUMN_EXISTS: &str = "SELECT EXISTS(SELECT 1 FROM information_schema.columns
    WHERE table_schema = 'public' AND table_name = 'agents' AND column_name = 'profile_media_type')";

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.agent", EditorialHtml)
}

struct EditorialHtml;

impl NativeAction for EditorialHtml {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: KEY, phase: "after_expand", checksum: "html-profile-retire-format-and-source",
            required: true, compatible_checksums: &["html-profile-1-preserve-source"],
            requires_schema: &["agents.personality", "agents.job_description"],
            when_any: &[Trigger::ColumnRemoved("agents.profile_media_type")],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        if !has_format_column(tx, database).await? { return Ok(true); }
        query_scalar("SELECT NOT EXISTS(SELECT 1 FROM public.agents
                      WHERE profile_media_type IS DISTINCT FROM 'text/html')")
            .fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify historical Agent profiles", &error))
    }

    async fn apply(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _: bool) -> Result<(), String> {
        match apply_locked(tx, database).await? {
            Outcome::Applied { .. } => Ok(()),
            Outcome::LegacyRequired => Err("A historical Agent profile could not be converted; original fields retained for review".into()),
        }
    }
}

async fn has_format_column(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    query_scalar(FORMAT_COLUMN_EXISTS).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect Agent profile format", &error))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case", tag = "status")]
enum Outcome {
    Applied { converted: usize },
    LegacyRequired,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Agent editorial migration request")?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|error| format!("start Agent editorial migration: {error}"))?;
    let outcome = runtime.block_on(apply(&request.database))?;
    send(output, serde_json::to_value(outcome).map_err(|_| "encode Agent editorial migration receipt")?)
        .map_err(str::to_owned)
}

async fn apply(database: &Settings) -> Result<Outcome, String> {
    let mut connection = database.connect_for_write("galaris-agent-editorial").await
        .map_err(|error| format!("connect Agent editorial migration: {error}"))?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(database, "begin Agent editorial page", &error))?;
    match apply_locked(&mut tx, database).await {
        Ok(outcome @ Outcome::Applied { .. }) => {
            tx.commit().await.map_err(|error| sql_diagnostic(database, "commit Agent editorial page", &error))?;
            Ok(outcome)
        }
        Ok(Outcome::LegacyRequired) => {
            tx.rollback().await.map_err(|error| sql_diagnostic(database, "release unsupported Agent editorial page", &error))?;
            Ok(Outcome::LegacyRequired)
        }
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", sql_diagnostic(database, "roll back Agent editorial page", &error))),
        },
    }
}

async fn apply_locked(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<Outcome, String> {
    if !has_format_column(tx, database).await? {
        return Ok(Outcome::Applied { converted: 0 });
    }
    // This is the incumbent first 500 rows in ID order, including archived
    // profiles. Blocking FOR UPDATE is deliberate: a locked profile cannot
    // be skipped before retiring the legacy format column.
    let rows = query("SELECT id, profile_media_type, octet_length(personality) AS personality_bytes,
            octet_length(job_description) AS job_bytes
         FROM public.agents WHERE profile_media_type IS DISTINCT FROM 'text/html'
         ORDER BY id LIMIT 500 FOR UPDATE")
        .fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "lock Agent editorial page", &error))?;
    let decode = |error| sql_diagnostic(database, "decode Agent editorial page", &error);
    let mut windows = Vec::new();
    let mut window = Vec::new();
    let mut window_bytes = 0;
    for row in &rows {
        let media: Option<&str> = row.try_get("profile_media_type").map_err(decode)?;
        let personality: Option<i32> = row.try_get("personality_bytes").map_err(decode)?;
        let job: Option<i32> = row.try_get("job_bytes").map_err(decode)?;
        if [personality, job].into_iter().flatten().any(|bytes| {
            let media = media_type(media);
            !matches!(media, "text/plain" | "text/markdown" | "text/x-markdown")
                || (media == "text/plain" && bytes as usize > MAX_RICH_TEXT_HTML_BYTES)
        }) {
            return Ok(Outcome::LegacyRequired);
        }
        // Size windows by the raw input, but don't treat the serialized HTML
        // cap as a source cap for a Markdown profile that may contract.
        let bytes = personality.unwrap_or(0) as usize + job.unwrap_or(0) as usize;
        if window_bytes + bytes > SOURCE_WINDOW_BYTES && !window.is_empty() {
            windows.push(std::mem::take(&mut window));
            window_bytes = 0;
        }
        window.push(row.try_get::<i32, _>("id").map_err(decode)?);
        window_bytes += bytes;
    }
    if !window.is_empty() { windows.push(window); }
    if windows.len() > 1 {
        // Check a large page before writing business rows; then render its
        // locked source again per window rather than creating a TEMP table.
        for window in &windows {
            if render_window(tx, database, window).await?.is_none() {
                return Ok(Outcome::LegacyRequired);
            }
        }
    }
    for window in &windows {
        let Some(profile) = render_window(tx, database, window).await? else {
            if windows.len() == 1 { return Ok(Outcome::LegacyRequired); }
            return Err("A prequalified Agent editorial page could not be rendered.".into());
        };
        // Neither the timestamps/actors nor the old JSON source is written.
        // Atlas retires the source and format columns after this postcondition.
        let updated = query("UPDATE public.agents AS agent SET personality = prepared.personality,
                job_description = prepared.job, profile_media_type = 'text/html'
            FROM unnest($1::int[], $2::text[], $3::text[]) AS prepared(id, personality, job)
            WHERE agent.id = prepared.id")
            .bind(window).bind(profile.personalities).bind(profile.jobs)
            .execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "write Agent editorial page", &error))?;
        if updated.rows_affected() != window.len() as u64 {
            return Err("The converted Agent editorial page was not updated in full.".into());
        }
    }
    Ok(Outcome::Applied { converted: rows.len() })
}

struct Profiles {
    personalities: Vec<Option<String>>,
    jobs: Vec<Option<String>>,
}

async fn render_window(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, ids: &[i32],
) -> Result<Option<Profiles>, String> {
    let rows = query("SELECT personality, job_description, profile_media_type FROM public.agents
            WHERE id = ANY($1::int[]) ORDER BY id")
        .bind(ids).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read Agent editorial source window", &error))?;
    if rows.len() != ids.len() {
        return Err("The locked Agent editorial page changed before rendering.".into());
    }
    let mut profiles = Profiles {
        personalities: Vec::with_capacity(rows.len()),
        jobs: Vec::with_capacity(rows.len()),
    };
    let decode = |error| sql_diagnostic(database, "decode Agent editorial source window", &error);
    for row in rows {
        let media = media_type(row.try_get("profile_media_type").map_err(decode)?);
        let Some(personality) = render_field(row.try_get("personality").map_err(decode)?, media) else {
            return Ok(None);
        };
        let Some(job) = render_field(row.try_get("job_description").map_err(decode)?, media) else {
            return Ok(None);
        };
        profiles.personalities.push(personality);
        profiles.jobs.push(job);
    }
    Ok(Some(profiles))
}

fn media_type(media: Option<&str>) -> &str {
    media.filter(|value| !value.is_empty()).unwrap_or("text/markdown")
}

fn render_field(value: Option<&str>, media: &str) -> Option<Option<String>> {
    let Some(value) = value else { return Some(None) };
    let converted = match media {
        "text/plain" => convert_to_html(value, Format::PlainText, Profile::RichText, true),
        "text/markdown" => convert_historical_markdown_once(value, HistoricalLinkPolicy::RepairLegacyLinkLabels)
            .map(|result| result.html),
        "text/x-markdown" => convert_historical_markdown_once(value, HistoricalLinkPolicy::Strict)
            .map(|result| result.html),
        _ => return None,
    };
    converted.ok().map(Some)
}
