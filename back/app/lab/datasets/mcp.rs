//! MCP pagination is chronological. HTTP lists use the opposite order.
//! Only the typed HTTP projections may cross the tool boundary.
mod comparison;
mod economics;
mod estimate;
mod reviews;
mod summary;
pub(in crate::app::lab) use comparison::compare;
pub(super) use comparison::http as compare_http;
use super::{
    Dataset,
    cases::Case,
    configuration,
    runs::{Campaign, ResultRow, Run},
};
use crate::app::{harness::contracts::InferenceError, services::native_capabilities::LabRead};
use futures_util::TryStreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Lab arguments or missing resource");
const LARGE: InferenceError =
    InferenceError::InvalidRequest("Use summary_only or a smaller Lab page");
const MAX: usize = 1_000_000;
#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(in crate::app::lab) struct Page {
    pub(in crate::app::lab) limit: i64,
    pub(in crate::app::lab) offset: i64,
    summary_only: bool,
}
impl Default for Page {
    fn default() -> Self {
        Self {
            limit: 50,
            offset: 0,
            summary_only: false,
        }
    }
}

impl Page {
    pub(in crate::app::lab) fn parse(value: &Value) -> Result<Self, InferenceError> {
        if !value.is_object() {
            return Err(INVALID);
        }
        let page: Self = serde_json::from_value(value.clone()).map_err(|_| INVALID)?;
        if !matches!(page.limit, 10 | 20 | 50 | 100 | 500)
            || page.offset < 0
            || page.offset > i64::MAX - page.limit
        {
            return Err(INVALID);
        }
        Ok(page)
    }
}

fn size(item: &Value) -> Result<usize, InferenceError> {
    serde_json::to_vec(item)
        .map(|v| v.len())
        .map_err(|_| InferenceError::Storage)
}

pub(in crate::app::lab) fn response(row: impl serde::Serialize) -> Result<Value, InferenceError> {
    let value = serde_json::to_value(row).map_err(|_| InferenceError::Storage)?;
    if size(&value)? > MAX {
        return Err(LARGE);
    }
    Ok(value)
}

pub(in crate::app::lab) async fn query(
    tx: &mut Transaction<'_, Postgres>,
    key: &str,
    op: LabRead,
    id: Option<Uuid>,
    pagination: Option<&Value>,
    agent: i32,
    result: Option<Uuid>,
) -> Result<Value, InferenceError> {
    use LabRead::*;
    let page: Page = match pagination {
        Some(value) if op.paged() => Page::parse(value)?,
        None if !op.paged() => Page {
            limit: 1,
            ..Page::default()
        },
        _ => return Err(INVALID),
    };
    if op == PromptDefaults {
        let (config, suffix) = super::create::preview(tx, key, None)
            .await
            .map_err(|_| InferenceError::Storage)?;
        return Ok(
            json!({"configuration":config,"parameters":super::edit::defaults(key).map_err(|_|InferenceError::Storage)?,"prompt_suffix":suffix}),
        );
    }
    let mut campaign = None;
    // Lock the entire parent path before listing, including when a page is empty.
    let parent = match op {
        CaseList | RunList => Some(
            "SELECT d.id FROM lab_evaluation_datasets d WHERE d.mechanism=$1 AND d.id=$2 AND d.deleted_at IS NULL FOR SHARE",
        ),
        RunResults | CampaignList => Some(
            "SELECT r.id FROM lab_evaluation_runs r JOIN lab_evaluation_datasets d ON d.id=r.dataset_id WHERE d.mechanism=$1 AND r.id=$2 AND d.deleted_at IS NULL AND r.deleted_at IS NULL FOR SHARE",
        ),
        ReviewGet => return reviews::candidate(tx, key, id, result, agent).await,
        ReviewList => return reviews::pages(tx, key, id, &page).await,
        _ => None,
    };
    if let Some(sql) = parent {
        sqlx::query(sql)
            .bind(key)
            .bind(id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(INVALID)?;
    }
    if op == CampaignGet {
        campaign=Some(sqlx::query_as::<_,Campaign>("SELECT c.id,c.sequence,c.status,c.configuration,c.created_at,'[]'::jsonb AS results
           FROM lab_judgment_campaigns c JOIN lab_evaluation_runs r ON r.id=c.run_id JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
           WHERE d.mechanism=$1 AND c.id=$2 AND c.deleted_at IS NULL AND r.deleted_at IS NULL AND d.deleted_at IS NULL FOR SHARE")
           .bind(key).bind(id).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(INVALID)?);
    }
    let mut items = Vec::new();
    let mut bytes = 0;
    let mut next = None;
    // Read one extra row to establish continuity. Stop buffering as soon as the
    // response cannot fit, even for large case snapshots.
    macro_rules! collect {
        ($query:expr) => {{
            let mut stream = $query
                .bind(page.limit + 1)
                .bind(page.offset)
                .fetch(&mut **tx);
            while let Some(row) = stream
                .try_next()
                .await
                .map_err(|_| InferenceError::Storage)?
            {
                if items.len() == page.limit as usize {
                    next = Some(page.offset + page.limit);
                    break;
                }
                let item = serde_json::to_value(row).map_err(|_| InferenceError::Storage)?;
                bytes += size(&item)?;
                if bytes > MAX {
                    return Err(LARGE);
                }
                items.push(item);
            }
        }};
    }
    match op {
        DatasetList if page.summary_only => collect!(sqlx::query_as::<_, summary::Dataset>(
            "SELECT id,revision,name,created_at FROM lab_evaluation_datasets
             WHERE mechanism=$1 AND deleted_at IS NULL
             ORDER BY created_at,id LIMIT $2 OFFSET $3",
        )
        .bind(key)),
        // These child pages inherit the mechanism and active parent checks
        // above. FOR SHARE keeps that path live even on empty pages.
        CaseList if page.summary_only => collect!(sqlx::query_as::<_, summary::Case>(
            "SELECT id,revision,name,created_at,readiness,enabled FROM lab_evaluation_cases
             WHERE dataset_id=$1 AND deleted_at IS NULL ORDER BY created_at,id LIMIT $2 OFFSET $3",
        )
        .bind(id)),
        RunList if page.summary_only => collect!(sqlx::query_as::<_, summary::Run>(
            "SELECT id,status,created_at,score_percent FROM lab_evaluation_runs
             WHERE dataset_id=$1 AND deleted_at IS NULL ORDER BY created_at,id LIMIT $2 OFFSET $3",
        )
        .bind(id)),
        RunResults if page.summary_only => collect!(sqlx::query_as::<_, summary::ResultRow>(
            "SELECT id,repetition,verdict,score_percent,created_at FROM lab_evaluation_run_cases
             WHERE run_id=$1 AND deleted_at IS NULL ORDER BY created_at,id LIMIT $2 OFFSET $3",
        )
        .bind(id)),
        CampaignList if page.summary_only => collect!(sqlx::query_as::<_, summary::Campaign>(
            "SELECT id,status,created_at FROM lab_judgment_campaigns
             WHERE run_id=$1 AND deleted_at IS NULL ORDER BY sequence LIMIT $2 OFFSET $3",
        )
        .bind(id)),
        DatasetList | DatasetGet => {
            collect!(sqlx::query_as::<_, Dataset>(concat!(
                include_str!("datasets.sql"),
                " ORDER BY d.created_at,d.id LIMIT $3 OFFSET $4"
            ))
            .bind(key)
            .bind(id));
            let mut fallback = None;
            for item in &mut items {
                configuration::resolve(tx, key, &mut item["configuration"], &mut fallback)
                    .await
                    .map_err(|_| InferenceError::Storage)?;
            }
        }
        CaseList | CaseGet => collect!(sqlx::query_as::<_, Case>(
            "SELECT c.* FROM lab_evaluation_cases c JOIN lab_evaluation_datasets d ON d.id=c.dataset_id
             WHERE d.mechanism=$1 AND (CASE WHEN $3 THEN c.id ELSE c.dataset_id END)=$2
               AND c.deleted_at IS NULL AND d.deleted_at IS NULL
             ORDER BY c.created_at,c.id LIMIT $4 OFFSET $5",
        )
        .bind(key)
        .bind(id)
        .bind(op == CaseGet)),
        RunList | RunGet => collect!(sqlx::query_as::<_, Run>(concat!(
            "SELECT ", include_str!("run_columns.sql"), " ", include_str!("runs.sql"),
            " AND d.deleted_at IS NULL AND (CASE WHEN $3 THEN r.id ELSE r.dataset_id END)=$2
              ORDER BY r.created_at,r.id LIMIT $4 OFFSET $5"
        ))
        .bind(key)
        .bind(id)
        .bind(op == RunGet)),
        RunResults => collect!(sqlx::query_as::<_, ResultRow>(
            "SELECT * FROM lab_evaluation_run_cases WHERE run_id=$1 AND deleted_at IS NULL
             ORDER BY created_at,id LIMIT $2 OFFSET $3",
        )
        .bind(id)),
        CampaignList => collect!(sqlx::query_as::<_, Campaign>(
            "SELECT id,sequence,status,configuration,created_at,'[]'::jsonb AS results
             FROM lab_judgment_campaigns WHERE run_id=$1 AND deleted_at IS NULL
             ORDER BY sequence LIMIT $2 OFFSET $3",
        )
        .bind(id)),
        CampaignGet => collect!(sqlx::query_scalar::<_, Value>(
            "SELECT jsonb_build_object('id',id,'result_id',result_id,'status',status,'verdict',verdict,
                         'score_percent',score_percent)
                || CASE WHEN $2 THEN '{}'::jsonb
                        ELSE jsonb_build_object('output',output,'cost',cost,'duration',duration,'error',error) END
             FROM lab_judgment_results WHERE campaign_id=$1 AND deleted_at IS NULL
             ORDER BY created_at,id LIMIT $3 OFFSET $4",
        )
        .bind(id)
        .bind(page.summary_only)),
        _ => return Err(INVALID),
    }
    let mut value = if op.paged() {
        json!({"items":items,"next_offset":next})
    } else {
        items.pop().ok_or(INVALID)?
    };
    if let Some(header) = campaign {
        value["campaign"] = json!(header)
    }
    if size(&value)? > MAX {
        return Err(LARGE);
    }
    Ok(value)
}
