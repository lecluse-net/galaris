//! Bounded rich-text conversion of historical Task objectives.
//!
//! The compiled action keeps exact sources and an open receipt for rejected
//! rows. Older mixed images can still request an all-or-nothing page.

use std::io::{BufRead, Write};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger};
use galaris_editorial::{
    Format, HistoricalLinkPolicy, MAX_RICH_TEXT_HTML_BYTES, Profile, convert_historical_markdown, convert_to_html,
};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};

#[cfg(test)]
#[path = "editorial_migration_tests.rs"]
mod integration;

const SOURCE_WINDOW_BYTES: usize = 8 * 1024 * 1024;
const KEY: &str = "app.task.editorial_html";
const PENDING: &str = "SELECT EXISTS(SELECT 1 FROM public.tasks WHERE objective_media_type <> 'text/html')";

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.task", EditorialHtml)
}

struct EditorialHtml;

impl NativeAction for EditorialHtml {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: KEY, phase: "after_expand", checksum: "html-profile-1-preserve-source",
            required: true, compatible_checksums: &[],
            requires_schema: &["tasks.objective_media_type", "tasks.objective_legacy_source"],
            when_any: &[Trigger::ColumnAdded("tasks.objective_media_type")],
        }
    }

    fn can_resume_on_current_schema(&self) -> bool { true }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        query_scalar::<_, bool>(PENDING).fetch_one(&mut **tx).await.map(|pending| !pending)
            .map_err(|error| diagnostic(database, "verify historical Task objectives", &error))
    }

    async fn apply(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _: bool) -> Result<(), String> {
        apply_locked(tx, database, Admission::PreserveRejected).await.map(|_| ())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Admission {
    WholePage,
    PreserveRejected,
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
        .map_err(|_| "invalid Task editorial migration request")?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|error| format!("start Task editorial migration: {error}"))?;
    let outcome = runtime.block_on(apply(&request.database))?;
    send(output, serde_json::to_value(outcome).map_err(|_| "encode Task editorial migration receipt")?)
        .map_err(str::to_owned)
}

async fn apply(database: &Settings) -> Result<Outcome, String> {
    let mut connection = database.connect_for_write("galaris-task-editorial").await
        .map_err(|error| format!("connect Task editorial migration: {error}"))?;
    let mut tx = connection.begin().await.map_err(|error| diagnostic(database, "begin", &error))?;
    match apply_locked(&mut tx, database, Admission::WholePage).await {
        Ok(outcome @ Outcome::Applied { .. }) => {
            tx.commit().await.map_err(|error| diagnostic(database, "commit", &error))?;
            Ok(outcome)
        }
        Ok(Outcome::LegacyRequired) => {
            tx.rollback().await.map_err(|error| diagnostic(database, "release unsupported page", &error))?;
            Ok(Outcome::LegacyRequired)
        }
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", diagnostic(database, "rollback", &error))),
        },
    }
}

async fn apply_locked(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, admission: Admission,
) -> Result<Outcome, String> {
    // Keep the historical first 500 rows and locks, including archived
    // tasks. Only read their body bytes in bounded windows.
    let rows = query("SELECT id::text AS identifier, objective_media_type,
              octet_length(objective) AS source_bytes
         FROM public.tasks WHERE objective_media_type <> 'text/html'
         ORDER BY id LIMIT 500 FOR UPDATE SKIP LOCKED")
        .fetch_all(&mut **tx).await
        .map_err(|error| diagnostic(database, "read pending page", &error))?;
    let decode = |error| diagnostic(database, "decode pending page", &error);
    if rows.is_empty() {
        return Ok(Outcome::Applied { converted: 0 });
    }

    let mut windows = SourceWindows::default();
    for row in &rows {
        let media: &str = row.try_get("objective_media_type").map_err(decode)?;
        let source: Option<i32> = row.try_get("source_bytes").map_err(decode)?;
        if source.is_some_and(|bytes| !source_limit(media).is_some_and(|max| bytes as usize <= max)) {
            if admission == Admission::WholePage { return Ok(Outcome::LegacyRequired); }
            continue;
        }
        windows.push(row.try_get("identifier").map_err(decode)?, source.unwrap_or(0) as usize);
    }
    let windows = windows.into_windows();
    if admission == Admission::WholePage && windows.len() > 1 {
        // Qualify the entire locked page before updating any Task. Large
        // pages render again in the same transaction instead of holding all
        // rendered copies in memory or requiring database TEMP privileges.
        for window in &windows {
            if render_window(tx, database, window).await?.iter().any(Option::is_none) {
                return Ok(Outcome::LegacyRequired);
            }
        }
    }
    let mut converted = 0;
    for window in &windows {
        let content = render_window(tx, database, window).await?;
        if admission == Admission::WholePage && content.iter().any(Option::is_none) {
            if windows.len() == 1 {
                return Ok(Outcome::LegacyRequired);
            }
            return Err("A prequalified Task objective window could not be rendered.".into());
        }
        let (identifiers, body): (Vec<_>, Vec<_>) = window.iter().zip(content)
            .filter_map(|(id, html)| html.map(|html| (id.as_str(), html))).unzip();
        if identifiers.is_empty() { continue; }
        let updated = query("UPDATE public.tasks AS task SET objective_legacy_source = task.objective,
                objective = prepared.body, objective_media_type = 'text/html', updated_at = now()
             FROM unnest($1::text[], $2::text[]) AS prepared(identifier, body)
             WHERE task.id = prepared.identifier::uuid")
            .bind(&identifiers).bind(body).execute(&mut **tx).await
            .map_err(|error| diagnostic(database, "write converted page", &error))?;
        if updated.rows_affected() != identifiers.len() as u64 {
            return Err("The converted Task page was not updated in full.".into());
        }
        converted += identifiers.len();
    }
    if admission == Admission::PreserveRejected && converted != rows.len() {
        eprintln!("DbAdmin {KEY}: {converted} converted, {} retained for review or retry", rows.len() - converted);
    }
    Ok(Outcome::Applied { converted })
}

async fn render_window(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    window: &[String],
) -> Result<Vec<Option<Option<String>>>, String> {
    let rows = query(
        "SELECT task.objective_media_type, task.objective
         FROM public.tasks task
         JOIN unnest($1::text[]) WITH ORDINALITY AS selected(identifier, position)
             ON task.id = selected.identifier::uuid
         ORDER BY selected.position",
    ).bind(window).fetch_all(&mut **tx).await
        .map_err(|error| diagnostic(database, "read objective source window", &error))?;
    if rows.len() != window.len() {
        return Err("The locked Task objective page changed before rendering.".into());
    }
    let decode = |error| diagnostic(database, "decode objective source window", &error);
    let mut content = Vec::with_capacity(rows.len());
    for row in &rows {
        content.push(render_objective(
            row.try_get("objective").map_err(decode)?,
            row.try_get("objective_media_type").map_err(decode)?,
        ));
    }
    Ok(content)
}

#[derive(Default)]
struct SourceWindows {
    done: Vec<Vec<String>>,
    pending: Vec<String>,
    bytes: usize,
}

impl SourceWindows {
    fn push(&mut self, id: String, bytes: usize) {
        if self.bytes + bytes > SOURCE_WINDOW_BYTES && !self.pending.is_empty() {
            self.done.push(std::mem::take(&mut self.pending));
            self.bytes = 0;
        }
        self.pending.push(id);
        self.bytes += bytes;
    }

    fn into_windows(mut self) -> Vec<Vec<String>> {
        if !self.pending.is_empty() {
            self.done.push(self.pending);
        }
        self.done
    }
}

fn source_limit(media_type: &str) -> Option<usize> {
    match media_type {
        // Literal serialization cannot be shorter than its source. Markdown
        // can contract, so read a large stored source alone in its window.
        "text/plain" => Some(MAX_RICH_TEXT_HTML_BYTES),
        "text/markdown" | "text/x-markdown" => Some(usize::MAX),
        _ => None,
    }
}

fn render_objective(source: Option<&str>, media_type: &str) -> Option<Option<String>> {
    let Some(source) = source else { return Some(None) };
    if source.len() > source_limit(media_type)? {
        return None;
    }
    let profile = Profile::RichText;
    let rendered = match media_type {
        "text/plain" => convert_to_html(source, Format::PlainText, profile, true),
        "text/markdown" => convert_historical_markdown(source, HistoricalLinkPolicy::RepairLegacyLinkLabels)
            .map(|result| result.html),
        "text/x-markdown" => convert_historical_markdown(source, HistoricalLinkPolicy::Strict)
            .map(|result| result.html),
        _ => return None,
    };
    // Every renderer rejection goes through the historical path. An actual SQL
    // or protocol error, handled by the caller, is never a fallback receipt.
    rendered.ok().map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_literal_objectives_keep_the_original_page_boundaries() {
        let mut windows = SourceWindows::default();
        for id in 0..5 {
            windows.push(id.to_string(), MAX_RICH_TEXT_HTML_BYTES);
        }
        windows.push("null".into(), 0);
        assert_eq!(windows.into_windows(), [
            vec!["0", "1", "2", "3"], vec!["4", "null"],
        ]);
        let mut windows = SourceWindows::default();
        windows.push("large archive".into(), SOURCE_WINDOW_BYTES + 1);
        windows.push("ordinary archive".into(), 1);
        assert_eq!(windows.into_windows(), [vec!["large archive"], vec!["ordinary archive"]]);
    }

    #[test]
    fn task_renders_supported_markdown_and_preserves_legacy_mime_behavior() {
        let bounded = "# État\n\n| Result |\n| :--- |\n| **Kept** |\n\n- Un\n- Deux\n\n[audit](console://work/evidence.txt)";
        let html = render_objective(Some(bounded), "text/markdown").flatten().unwrap();
        assert!(html.contains("<th style=\"text-align: left\">Result</th>"));
        assert!(html.contains("href=\"console://work/evidence.txt\""));
        let relative = "[old label](legacy-relative)";
        assert_eq!(
            render_objective(Some(relative), "text/markdown").flatten().as_deref(),
            Some("<p><span>old label</span></p>"),
        );
        assert!(render_objective(Some(relative), "text/x-markdown").is_none());
        for supported in [
            "<script>fixture</script>",
            "[label][ref]\n\n[ref]: https://example.test/a", "A paragraph\ncontinued on a second line",
            "- Parent\n  - Nested", "Look ***bold and italic***", "```\ncode\n```",
            "Littéral &copy;", "[protocol](ftp://example.test/a)",
            "[scheme](mailto:fixture@example.test)", "[query](https://example.test/a?format=old)",
            "[label](https://pépite.example.test/a)", "[label](document://folders/)",
            "[label](https://%C3%A9.example.test/a)",
            "[label](https://:@example.test/a)", "[label](mailto:///)",
            "Result with \u{1c} a control",
        ] {
            assert!(render_objective(Some(supported), "text/markdown").is_some(), "{supported:?}");
        }
        for unsupported in [
            "![image](https://example.test/a.png)",
        ] {
            assert!(render_objective(Some(unsupported), "text/markdown").is_none(), "{unsupported:?}");
        }
    }
}

fn diagnostic(database: &Settings, stage: &str, error: &galaris_database::Error) -> String {
    // The operator needs the failure class, never stored objective text.
    if let Some(pg) = error.as_database_error() {
        return format!("Task editorial migration {stage}: SQLSTATE {}", pg.code().as_deref().unwrap_or("unknown"));
    }
    format!("Task editorial migration {stage}: {}", database.diagnostic(error))
}
