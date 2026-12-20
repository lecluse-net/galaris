//! Both projections pin the active campaign path. A candidate discloses
//! automatic judgment only to an agent with its own immutable submission.
use super::{INVALID, InferenceError, LARGE, MAX, Page, size};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

const VISIBLE: &str = "
    FROM lab_judgment_campaigns c
    JOIN lab_evaluation_runs r ON r.id=c.run_id
    JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
    WHERE d.mechanism=$1 AND c.id=$2 AND c.deleted_at IS NULL
      AND r.deleted_at IS NULL AND d.deleted_at IS NULL FOR SHARE";

pub(super) async fn candidate(
    db: &mut PgConnection,
    mechanism: &str,
    campaign: Option<Uuid>,
    result: Option<Uuid>,
    agent: i32,
) -> Result<Value, InferenceError> {
    sqlx::query_scalar(&format!(
        "WITH visible AS MATERIALIZED (SELECT c.id,c.run_id,c.configuration {VISIBLE})
         SELECT jsonb_build_object('result_id',r.id,'campaign_id',c.id,'rubric',c.configuration->'rubric',
             'input',r.case_snapshot->'input_data','expected',r.case_snapshot->'expected_output',
             'output',r.actual_output,
             'review',CASE WHEN a.id IS NOT NULL THEN jsonb_build_object(
                 'id',a.id,'author_kind','agent','agent_id',a.agent_id,
                 'work_uri','galaris://work/'||a.work_id,'result_id',a.result_id,'campaign_id',a.campaign_id,
                 'assessment',a.assessment,'score_percent',a.score_percent,'verdict',a.verdict) END)
             || CASE WHEN a.id IS NULL THEN '{{}}'::jsonb ELSE jsonb_build_object('automatic_judgment',j.output) END
         FROM visible c JOIN lab_evaluation_run_cases r ON r.run_id=c.run_id
         LEFT JOIN lab_agent_reviews a ON a.campaign_id=c.id AND a.result_id=r.id
              AND a.agent_id=$4 AND a.deleted_at IS NULL
         LEFT JOIN lab_judgment_results j ON j.campaign_id=a.campaign_id AND j.result_id=a.result_id
              AND j.deleted_at IS NULL
         WHERE r.id=$3 AND r.deleted_at IS NULL AND c.configuration ? 'rubric' AND r.case_snapshot ? 'input_data'"
    ))
    .bind(mechanism)
    .bind(campaign)
    .bind(result)
    .bind(agent)
    .fetch_optional(db)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(INVALID)
}

#[derive(Default, serde::Serialize)]
struct Section {
    items: Vec<Value>,
    next_offset: Option<i64>,
    #[serde(skip)]
    bytes: usize,
}

pub(super) async fn pages(
    db: &mut PgConnection,
    mechanism: &str,
    campaign: Option<Uuid>,
    page: &Page,
) -> Result<Value, InferenceError> {
    use futures_util::TryStreamExt;

    // Keep independent limits, offsets and byte caps in the same snapshot.
    // The outer join distinguishes a valid empty page from a missing parent.
    let sql = format!(
        "WITH visible AS MATERIALIZED (SELECT c.id {VISIBLE})
         SELECT p.human,p.item FROM visible c LEFT JOIN LATERAL (
             (SELECT false AS human,id,jsonb_build_object(
                 'id',id,'author_kind','agent','agent_id',agent_id,'work_uri','galaris://work/'||work_id,
                 'result_id',result_id,'campaign_id',campaign_id,'assessment',assessment,
                 'score_percent',score_percent,'verdict',verdict) AS item
              FROM lab_agent_reviews WHERE campaign_id=c.id AND deleted_at IS NULL
              ORDER BY id LIMIT $3 OFFSET $4)
             UNION ALL
             (SELECT true,id,jsonb_build_object(
                 'id',id,'author_kind','human','reviewer_id',reviewer_id,'result_id',result_id,
                 'assessment',assessment,'score_percent',score_percent,'verdict',verdict)
              FROM lab_human_reviews WHERE campaign_id=c.id AND deleted_at IS NULL
              ORDER BY id LIMIT $3 OFFSET $4)
         ) p ON true ORDER BY p.human,p.id"
    );
    let mut rows = sqlx::query_as::<_, (Option<bool>, Option<Value>)>(&sql)
        .bind(mechanism)
        .bind(campaign)
        .bind(page.limit + 1)
        .bind(page.offset)
        .fetch(db);
    let mut agents = Section::default();
    let mut humans = Section::default();
    let mut found = false;
    while let Some((human, row)) = rows.try_next().await.map_err(|_| InferenceError::Storage)? {
        found = true;
        let Some(human) = human else { break };
        let section = if human { &mut humans } else { &mut agents };
        if section.items.len() == page.limit as usize {
            section.next_offset = Some(page.offset + page.limit);
            continue;
        }
        let item = row.ok_or(InferenceError::Storage)?;
        section.bytes += size(&item)?;
        if section.bytes > MAX {
            return Err(LARGE);
        }
        section.items.push(item);
    }
    if !found {
        return Err(INVALID);
    }
    Ok(json!({"agents":agents,"humans":humans}))
}
