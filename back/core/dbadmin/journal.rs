//! Durable results of DbAdmin synchronizations.

use galaris_database::{Connection, Settings, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::APPLICATION_NAME;

const STORED_ISSUES: usize = 100;
const ISSUE_MESSAGE_LENGTH: usize = 4_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JournalRun {
    database: Settings,
    run_id: String,
    mode: String,
    verdict: String,
    scope_fingerprint: String,
    target_fingerprint: String,
    started_at: String,
    finished_at: String,
    issue_count: usize,
    fatal_issue_count: usize,
    action_count: usize,
    required_columns_remaining: Vec<String>,
    issues: Vec<Issue>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Issue {
    phase: String,
    object_name: Option<String>,
    fatal: bool,
    message: String,
}

impl JournalRun {
    pub(crate) async fn persist(&self) -> Result<(), String> {
        if self.issues.len() != self.issue_count.min(STORED_ISSUES)
            || self.fatal_issue_count > self.issue_count
            || self
                .issues
                .iter()
                .any(|issue| issue.message.chars().count() > ISSUE_MESSAGE_LENGTH)
        {
            return Err("invalid DbAdmin journal issue bounds".into());
        }
        let summary = json!({
            "verdict": self.verdict,
            "issues": self.issue_count,
            "fatal_issues": self.fatal_issue_count,
            "actions": self.action_count,
            "required_columns_remaining": self.required_columns_remaining,
        });
        let database = &self.database;
        let mut connection = database
            .connect_for_write(APPLICATION_NAME)
            .await
            .map_err(|error| format!("DbAdmin run journal connection: {error}"))?;
        let mut transaction = connection.begin().await.map_err(|error| {
            format!("begin DbAdmin run journal: {}", database.diagnostic(&error))
        })?;

        let written: Result<(), String> = async {
            query(
                "INSERT INTO public.dbadmin_runs
                   (id, mode, verdict, scope_fingerprint, target_fingerprint, started_at, finished_at, summary)
                 VALUES ($1::text::uuid, $2, $3, $4, $5, $6::text::timestamptz, $7::text::timestamptz, $8::text::jsonb)",
            )
            .bind(&self.run_id)
            .bind(&self.mode)
            .bind(&self.verdict)
            .bind(&self.scope_fingerprint)
            .bind(&self.target_fingerprint)
            .bind(&self.started_at)
            .bind(&self.finished_at)
            .bind(summary.to_string())
            .execute(&mut *transaction)
            .await
            .map_err(|error| format!("insert DbAdmin run: {}", database.diagnostic(&error)))?;
            if !self.issues.is_empty() {
                let issues = serde_json::to_string(&self.issues)
                    .map_err(|_| "could not encode DbAdmin issues")?;
                query(
                    "INSERT INTO public.dbadmin_issues (run_id, phase, object_name, fatal, message)
                     SELECT $1::text::uuid, issue->>'phase', issue->>'object_name',
                            (issue->>'fatal')::boolean, issue->>'message'
                       FROM jsonb_array_elements($2::text::jsonb) WITH ORDINALITY AS items(issue, position)
                      ORDER BY position",
                )
                .bind(&self.run_id)
                .bind(issues)
                .execute(&mut *transaction)
                .await
                .map_err(|error| format!("insert DbAdmin issues: {}", database.diagnostic(&error)))?;
            }
            Ok(())
        }.await;

        if let Err(error) = written {
            return match transaction.rollback().await {
                Ok(()) => Err(error),
                Err(rollback) => Err(format!(
                    "{error}\nrollback DbAdmin run journal: {}",
                    database.diagnostic(&rollback),
                )),
            };
        }
        transaction.commit().await.map_err(|error| {
            format!(
                "commit DbAdmin run journal: {}",
                database.diagnostic(&error)
            )
        })
    }
}

pub(crate) async fn latest(database: &Settings) -> Result<Option<String>, String> {
    let mut connection = database
        .connect_read_only(APPLICATION_NAME)
        .await
        .map_err(|error| format!("DbAdmin status connection: {error}"))?;
    query_scalar(
        "SELECT json_build_object(
            'run_id', id, 'mode', mode, 'verdict', verdict,
            'started_at', started_at, 'finished_at', finished_at, 'summary', summary
         )::text
         FROM public.dbadmin_runs
         ORDER BY started_at DESC LIMIT 1",
    )
    .fetch_optional(&mut connection)
    .await
    .map_err(|error| format!("read DbAdmin status: {}", database.diagnostic(&error)))
}
