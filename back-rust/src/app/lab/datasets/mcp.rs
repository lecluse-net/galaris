//! MCP pagination is chronological. HTTP lists use the opposite order.
//! Only the typed HTTP projections may cross the tool boundary.
mod comparison;
mod economics;
mod estimate;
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
    if matches!(op, CampaignGet | ReviewGet | ReviewList) {
        campaign=Some(sqlx::query_as::<_,Campaign>("SELECT c.id,c.sequence,c.status,c.configuration,c.created_at,'[]'::jsonb AS results
           FROM lab_judgment_campaigns c JOIN lab_evaluation_runs r ON r.id=c.run_id JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
           WHERE d.mechanism=$1 AND c.id=$2 AND c.deleted_at IS NULL AND r.deleted_at IS NULL AND d.deleted_at IS NULL FOR SHARE")
           .bind(key).bind(id).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(INVALID)?);
    }
    if op == ReviewGet {
        return sqlx::query_scalar("SELECT jsonb_build_object('result_id',r.id,'campaign_id',c.id,'rubric',c.configuration->'rubric',
                    'input',r.case_snapshot->'input_data','expected',r.case_snapshot->'expected_output','output',r.actual_output,
                    'review',CASE WHEN a.id IS NOT NULL THEN jsonb_build_object('id',a.id,'author_kind','agent','agent_id',a.agent_id,
                        'work_uri','galaris://work/'||a.work_id,'result_id',a.result_id,'campaign_id',a.campaign_id,
                        'assessment',a.assessment,'score_percent',a.score_percent,'verdict',a.verdict) END)
              || CASE WHEN a.id IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('automatic_judgment',j.output) END
            FROM lab_judgment_campaigns c JOIN lab_evaluation_run_cases r ON r.run_id=c.run_id
            LEFT JOIN lab_agent_reviews a ON a.campaign_id=c.id AND a.result_id=r.id AND a.agent_id=$3 AND a.deleted_at IS NULL
            LEFT JOIN lab_judgment_results j ON j.campaign_id=c.id AND j.result_id=r.id AND j.deleted_at IS NULL
            WHERE c.id=$1 AND r.id=$2 AND r.deleted_at IS NULL AND c.configuration ? 'rubric' AND r.case_snapshot ? 'input_data'")
            .bind(id).bind(result).bind(agent).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(INVALID);
    }
    if op == ReviewList {
        let mut output = json!({});
        for (kind,sql) in [
            ("agents","SELECT jsonb_build_object('id',id,'author_kind','agent','agent_id',agent_id,'work_uri','galaris://work/'||work_id,
                'result_id',result_id,'campaign_id',campaign_id,'assessment',assessment,'score_percent',score_percent,'verdict',verdict)
                FROM lab_agent_reviews WHERE campaign_id=$1 AND deleted_at IS NULL ORDER BY id LIMIT $2 OFFSET $3"),
            ("humans","SELECT jsonb_build_object('id',id,'author_kind','human','reviewer_id',reviewer_id,'result_id',result_id,
                'assessment',assessment,'score_percent',score_percent,'verdict',verdict)
                FROM lab_human_reviews WHERE campaign_id=$1 AND deleted_at IS NULL ORDER BY id LIMIT $2 OFFSET $3")
        ]{
            let mut rows=sqlx::query_scalar::<_,Value>(sql).bind(id).bind(page.limit+1).bind(page.offset).fetch(&mut **tx);
            let mut items=Vec::new();
            let mut next=None;
            let mut bytes=0;
            while let Some(row)=rows.try_next().await.map_err(|_|InferenceError::Storage)?{
                if items.len()==page.limit as usize{next=Some(page.offset+page.limit);break}
                bytes+=size(&row)?;
                if bytes>MAX{return Err(LARGE)}
                items.push(row);
            }
            output[kind]=json!({"items":items,"next_offset":next});
        }
        return Ok(output);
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
                let mut item = serde_json::to_value(row).map_err(|_| InferenceError::Storage)?;
                if page.summary_only {
                    item.as_object_mut()
                        .ok_or(InferenceError::Storage)?
                        .retain(|field, _| {
                            matches!(
                                field.as_str(),
                                "id" | "revision"
                                    | "name"
                                    | "result_id"
                                    | "campaign_id"
                                    | "agent_id"
                                    | "author_kind"
                                    | "status"
                                    | "readiness"
                                    | "enabled"
                                    | "score_percent"
                                    | "verdict"
                                    | "repetition"
                                    | "created_at"
                            )
                        });
                }
                bytes += size(&item)?;
                if bytes > MAX {
                    return Err(LARGE);
                }
                items.push(item);
            }
        }};
    }
    match op{
        DatasetList|DatasetGet=>{
            collect!(sqlx::query_as::<_,Dataset>("SELECT d.id,d.revision,d.mechanism,d.purpose,d.name,d.description,
                CASE WHEN d.mechanism <> 'dispatcher' THEN d.prompt_suffix END AS prompt_suffix,
                d.configuration,d.parameters,d.created_at,d.updated_at,count(c.id) AS case_count,
                count(c.id) FILTER(WHERE c.enabled AND c.readiness='ready') AS ready_case_count
                FROM lab_evaluation_datasets d LEFT JOIN lab_evaluation_cases c ON c.dataset_id=d.id AND c.deleted_at IS NULL
                WHERE d.mechanism=$1 AND ($2::uuid IS NULL OR d.id=$2) AND d.deleted_at IS NULL
                GROUP BY d.id ORDER BY d.created_at,d.id LIMIT $3 OFFSET $4").bind(key).bind(id));
            if !page.summary_only {
                let mut fallback=None;
                for item in &mut items{
                    configuration::resolve(tx,key,&mut item["configuration"],&mut fallback).await.map_err(|_|InferenceError::Storage)?;
                }
            }
        }
        CaseList|CaseGet=>collect!(sqlx::query_as::<_,Case>("SELECT c.* FROM lab_evaluation_cases c JOIN lab_evaluation_datasets d ON d.id=c.dataset_id
            WHERE d.mechanism=$1 AND (CASE WHEN $3 THEN c.id ELSE c.dataset_id END)=$2 AND c.deleted_at IS NULL AND d.deleted_at IS NULL ORDER BY c.created_at,c.id LIMIT $4 OFFSET $5").bind(key).bind(id).bind(op==CaseGet)),
        RunList|RunGet=>collect!(sqlx::query_as::<_,Run>(concat!(include_str!("runs.sql"),
            " AND d.deleted_at IS NULL AND (CASE WHEN $3 THEN r.id ELSE r.dataset_id END)=$2 ORDER BY r.created_at,r.id LIMIT $4 OFFSET $5")).bind(key).bind(id).bind(op==RunGet)),
        RunResults=>collect!(sqlx::query_as::<_,ResultRow>("SELECT * FROM lab_evaluation_run_cases WHERE run_id=$1 AND deleted_at IS NULL ORDER BY created_at,id LIMIT $2 OFFSET $3").bind(id)),
        CampaignList=>collect!(sqlx::query_as::<_,Campaign>("SELECT id,sequence,status,configuration,created_at,'[]'::jsonb AS results FROM lab_judgment_campaigns WHERE run_id=$1 AND deleted_at IS NULL ORDER BY sequence LIMIT $2 OFFSET $3").bind(id)),
        CampaignGet=>collect!(sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('id',id,'result_id',result_id,'status',status,'verdict',verdict,'output',output,'score_percent',score_percent,'cost',cost,'duration',duration,'error',error)
            FROM lab_judgment_results WHERE campaign_id=$1 AND deleted_at IS NULL ORDER BY created_at,id LIMIT $2 OFFSET $3").bind(id)),
        _=>return Err(INVALID),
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
