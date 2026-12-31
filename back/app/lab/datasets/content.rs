//! Single-record projections for approved character slices. Source joins
//! must reach the requested mechanism even for reviews and judgments.
use super::{
    Dataset,
    cases::Case,
    configuration,
    runs::{Campaign, ResultRow, Run},
};
use crate::app::inference::contracts::InferenceError;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Lab resource.");

pub(in crate::app::lab) async fn record(
    tx: &mut Transaction<'_, Postgres>,
    key: &str,
    kind: &str,
    id: Uuid,
) -> Result<Value, InferenceError> {
    macro_rules! read {
        ($q:expr) => {
            $q.bind(key)
                .bind(id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(|_| InferenceError::Storage)?
                .ok_or(INVALID)?
        };
    }
    Ok(match kind{
        "run"=>json!(read!(sqlx::query_as::<_,Run>(concat!("SELECT ", include_str!("run_columns.sql"), " ", include_str!("runs.sql"),
            " AND d.deleted_at IS NULL AND r.id=$2 FOR SHARE OF d,r")))),
        "case"=>json!(read!(sqlx::query_as::<_,Case>("SELECT c.* FROM lab_evaluation_cases c
            JOIN lab_evaluation_datasets d ON d.id=c.dataset_id
            WHERE d.mechanism=$1 AND c.id=$2 AND d.deleted_at IS NULL AND c.deleted_at IS NULL FOR SHARE"))),
        "dataset"=>{
            let mut item=read!(sqlx::query_as::<_,Dataset>("SELECT d.*,stats.*
                FROM lab_evaluation_datasets d CROSS JOIN LATERAL (
                    SELECT count(*) AS case_count,
                           count(*) FILTER(WHERE enabled AND readiness='ready') AS ready_case_count
                    FROM lab_evaluation_cases WHERE dataset_id=d.id AND deleted_at IS NULL
                ) stats WHERE d.mechanism=$1 AND d.id=$2 AND d.deleted_at IS NULL FOR SHARE OF d"));
            configuration::resolve(tx,key,&mut item.configuration,&mut None).await.map_err(|_|InferenceError::Storage)?;
            if key=="dispatcher"{item.prompt_suffix=None}
            json!(item)
        }
        "result"=>json!(read!(sqlx::query_as::<_,ResultRow>("SELECT c.* FROM lab_evaluation_run_cases c
            JOIN lab_evaluation_runs r ON r.id=c.run_id JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
            WHERE d.mechanism=$1 AND c.id=$2 AND c.deleted_at IS NULL AND r.deleted_at IS NULL AND d.deleted_at IS NULL FOR SHARE"))),
        "campaign"=>json!(read!(sqlx::query_as::<_,Campaign>("SELECT c.id,c.sequence,c.status,c.configuration,c.created_at,'[]'::jsonb AS results
            FROM lab_judgment_campaigns c JOIN lab_evaluation_runs r ON r.id=c.run_id JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
            WHERE d.mechanism=$1 AND c.id=$2 AND c.deleted_at IS NULL AND r.deleted_at IS NULL AND d.deleted_at IS NULL FOR SHARE"))),
        "judgment"|"review"=>{
            let projection=if kind=="judgment"{
                "SELECT jsonb_build_object('id',a.id,'result_id',a.result_id,'status',a.status,'verdict',a.verdict,'output',a.output,
                'score_percent',a.score_percent,'cost',a.cost,'duration',a.duration,'error',a.error)
                FROM lab_judgment_results a"
            }else{
                "SELECT jsonb_build_object('id',a.id,'author_kind','agent','agent_id',a.agent_id,'work_uri','galaris://work/'||a.work_id,
                'result_id',a.result_id,'campaign_id',a.campaign_id,'assessment',a.assessment,'score_percent',a.score_percent,'verdict',a.verdict)
                FROM lab_agent_reviews a"
            };
            let query=format!("{projection}
                JOIN lab_judgment_campaigns c ON c.id=a.campaign_id
                JOIN lab_evaluation_runs r ON r.id=c.run_id JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
                JOIN lab_evaluation_run_cases v ON v.id=a.result_id AND v.run_id=r.id
                WHERE d.mechanism=$1 AND a.id=$2 AND c.deleted_at IS NULL AND a.deleted_at IS NULL AND r.deleted_at IS NULL
                  AND d.deleted_at IS NULL AND v.deleted_at IS NULL FOR SHARE");
            read!(sqlx::query_scalar::<_,Value>(sqlx::AssertSqlSafe(query.as_str())))
        }
        _=>return Err(INVALID)
    })
}
