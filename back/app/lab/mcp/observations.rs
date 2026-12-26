//! An authenticated Lab receipt describes a past page. Reauthorize the
//! observed IDs under their original parent, even if the page has moved.
//! No configurations, prompts, model output or fresh rankings are loaded.
use super::*;
use sqlx::PgConnection;
use uuid::Uuid;

mod sources;
const DENIED: InferenceError = InferenceError::Forbidden;
type Check = Result<(), InferenceError>;

fn id(value: &Value) -> Result<Uuid, InferenceError> {
    value.as_str().and_then(|v| v.parse().ok()).ok_or(DENIED)
}

fn ids(value: &Value, key: &str) -> Result<Vec<Uuid>, InferenceError> {
    value
        .as_array()
        .ok_or(DENIED)?
        .iter()
        .map(|row| id(&row[key]))
        .collect()
}

fn page_ids(page: &Value, args: &Map<String, Value>) -> Result<Vec<Uuid>, InferenceError> {
    use crate::app::lab::datasets::mcp::Page;
    let input = args
        .get("pagination")
        .map(Page::parse)
        .transpose()
        .map_err(|_| DENIED)?
        .unwrap_or_default();
    let observed = ids(&page["items"], "id")?;
    let next = page.get("next_offset").ok_or(DENIED)?;
    if observed.len() > input.limit as usize
        || (!next.is_null()
            && (observed.len() != input.limit as usize
                || next.as_i64() != Some(input.offset + input.limit)))
    {
        return Err(DENIED);
    }
    Ok(observed)
}

async fn require_rows(
    db: &mut PgConnection,
    sql: &'static str,
    parent: Uuid,
    observed: &[Uuid],
) -> Check {
    if observed.is_empty() {
        return Ok(());
    }
    let rows = sqlx::query_scalar::<_, Uuid>(sql)
        .bind(parent)
        .bind(observed)
        .fetch_all(db)
        .await
        .map_err(|_| InferenceError::Storage)?;
    (rows.len() == observed.len()).then_some(()).ok_or(DENIED)
}

async fn require_path(
    db: &mut PgConnection,
    sql: &'static str,
    key: &str,
    observed: &[Uuid],
) -> Check {
    if observed.is_empty() {
        return Ok(());
    }
    let rows = sqlx::query_scalar::<_, Uuid>(sql)
        .bind(key)
        .bind(observed)
        .fetch_all(db)
        .await
        .map_err(|_| InferenceError::Storage)?;
    (rows.len() == observed.len()).then_some(()).ok_or(DENIED)
}

const DATASETS: &str = "SELECT id FROM lab_evaluation_datasets
    WHERE mechanism=$1 AND id=ANY($2) AND deleted_at IS NULL ORDER BY id FOR SHARE";
const RUNS: &str = "SELECT r.id FROM lab_evaluation_runs r
    JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
    WHERE d.mechanism=$1 AND r.id=ANY($2) AND r.deleted_at IS NULL AND d.deleted_at IS NULL
    ORDER BY r.id FOR SHARE";

pub(crate) async fn authorize_observation(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    op: LabRead,
    args: &Map<String, Value>,
    result: &Value,
) -> Check {
    use LabRead::*;
    let target = |field: &str| id(args.get(field).ok_or(DENIED)?);
    let mechanism = || args.get("mechanism").and_then(Value::as_str).ok_or(DENIED);
    match op {
        // LabRead::account has already checked the live account, execute
        // permission and the additional global grants for source tools.
        List | Get | Models | PromptDefaults => Ok(()),
        WorkCandidates | WorkList | SourceList | TopicAgentList | TopicPersonList
        | TopicPreview => sources::authorize(tx, op, args, result).await,
        ProcessCampaignGet => {
            let campaign = target("campaign_id")?;
            sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM lab_process_campaigns
                WHERE id=$1 AND owner_agent_id=$2 AND deleted_at IS NULL FOR SHARE",
            )
            .bind(campaign)
            .bind(agent)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(DENIED)?;
            require_rows(
                tx,
                "SELECT id FROM lab_process_cases
                WHERE campaign_id=$1 AND id=ANY($2) AND deleted_at IS NULL ORDER BY id FOR SHARE",
                campaign,
                &ids(&result["items"], "id")?,
            )
            .await
        }
        OperationGet => {
            let operation = target("operation_id")?;
            let action = sqlx::query_scalar::<_, String>(
                "SELECT input->>'action' FROM lab_operations
                WHERE id=$1 FOR SHARE",
            )
            .bind(operation)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(DENIED)?;
            if action != result["action"] {
                return Err(DENIED);
            }
            if action == "lab_work_analyze" {
                LabRead::inspect(tx, agent).await?
            }
            if !result["fingerprint"].is_null() {
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT id FROM lab_operation_results
                    WHERE operation_id=$1 AND deleted_at IS NULL FOR SHARE",
                )
                .bind(operation)
                .fetch_optional(&mut **tx)
                .await
                .map_err(|_| InferenceError::Storage)?
                .ok_or(DENIED)?;
            }
            Ok(())
        }
        DatasetList => require_path(tx, DATASETS, mechanism()?, &page_ids(result, args)?).await,
        DatasetGet | InputPreview => {
            require_path(tx, DATASETS, mechanism()?, &[target("dataset_id")?]).await
        }
        CaseGet => {
            require_path(
                tx,
                "SELECT c.id FROM lab_evaluation_cases c
            JOIN lab_evaluation_datasets d ON d.id=c.dataset_id
            WHERE d.mechanism=$1 AND c.id=ANY($2) AND c.deleted_at IS NULL AND d.deleted_at IS NULL
            ORDER BY c.id FOR SHARE",
                mechanism()?,
                &[target("case_id")?],
            )
            .await
        }
        RunGet => require_path(tx, RUNS, mechanism()?, &[target("run_id")?]).await,
        RunCompare => {
            let mut runs = vec![target("left_run_id")?, target("right_run_id")?];
            runs.dedup();
            require_path(tx, RUNS, mechanism()?, &runs).await
        }
        CaseList | RunList => {
            let dataset = target("dataset_id")?;
            require_path(tx, DATASETS, mechanism()?, &[dataset]).await?;
            let sql = if op == CaseList {
                "SELECT id FROM lab_evaluation_cases WHERE dataset_id=$1 AND id=ANY($2)
                    AND deleted_at IS NULL ORDER BY id FOR SHARE"
            } else {
                "SELECT id FROM lab_evaluation_runs WHERE dataset_id=$1 AND id=ANY($2)
                    AND deleted_at IS NULL ORDER BY id FOR SHARE"
            };
            require_rows(tx, sql, dataset, &page_ids(result, args)?).await
        }
        RunResults | CampaignList => {
            let run = target("run_id")?;
            require_path(tx, RUNS, mechanism()?, &[run]).await?;
            let sql = if op == RunResults {
                "SELECT id FROM lab_evaluation_run_cases WHERE run_id=$1 AND id=ANY($2)
                    AND deleted_at IS NULL ORDER BY id FOR SHARE"
            } else {
                "SELECT id FROM lab_judgment_campaigns WHERE run_id=$1 AND id=ANY($2)
                    AND deleted_at IS NULL ORDER BY id FOR SHARE"
            };
            require_rows(tx, sql, run, &page_ids(result, args)?).await
        }
        CampaignGet | ReviewList | ReviewGet => {
            let campaign = target("campaign_id")?;
            let run = sqlx::query_scalar::<_, Uuid>("SELECT c.run_id FROM lab_judgment_campaigns c
                JOIN lab_evaluation_runs r ON r.id=c.run_id JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
                WHERE d.mechanism=$1 AND c.id=$2 AND c.deleted_at IS NULL AND r.deleted_at IS NULL
                  AND d.deleted_at IS NULL FOR SHARE").bind(mechanism()?).bind(campaign)
                .fetch_optional(&mut **tx).await.map_err(|_| InferenceError::Storage)?.ok_or(DENIED)?;
            if op == CampaignGet {
                return require_rows(tx, "SELECT id FROM lab_judgment_results
                    WHERE campaign_id=$1 AND id=ANY($2) AND deleted_at IS NULL ORDER BY id FOR SHARE",
                    campaign, &page_ids(result,args)?).await;
            }
            if op == ReviewList {
                require_rows(tx, "SELECT id FROM lab_agent_reviews
                    WHERE campaign_id=$1 AND id=ANY($2) AND deleted_at IS NULL ORDER BY id FOR SHARE",
                    campaign, &page_ids(&result["agents"],args)?).await?;
                return require_rows(tx, "SELECT id FROM lab_human_reviews
                    WHERE campaign_id=$1 AND id=ANY($2) AND deleted_at IS NULL ORDER BY id FOR SHARE",
                    campaign, &page_ids(&result["humans"],args)?).await;
            }
            let candidate = target("result_id")?;
            require_rows(
                tx,
                "SELECT id FROM lab_evaluation_run_cases
                WHERE run_id=$1 AND id=ANY($2) AND deleted_at IS NULL FOR SHARE",
                run,
                &[candidate],
            )
            .await?;
            // Only the original author's submitted review grants access to the judgment.
            if !result["review"].is_null() || result.get("automatic_judgment").is_some() {
                sqlx::query_scalar::<_, Uuid>("SELECT id FROM lab_agent_reviews
                    WHERE campaign_id=$1 AND result_id=$2 AND agent_id=$3 AND id=$4 AND deleted_at IS NULL FOR SHARE")
                    .bind(campaign).bind(candidate).bind(agent).bind(id(&result["review"]["id"])?)
                    .fetch_optional(&mut **tx).await.map_err(|_| InferenceError::Storage)?.ok_or(DENIED)?;
                if !result["automatic_judgment"].is_null() {
                    sqlx::query_scalar::<_, Uuid>("SELECT id FROM lab_judgment_results
                        WHERE campaign_id=$1 AND result_id=$2 AND deleted_at IS NULL FOR SHARE")
                        .bind(campaign).bind(candidate).fetch_optional(&mut **tx)
                        .await.map_err(|_| InferenceError::Storage)?.ok_or(DENIED)?;
                }
            }
            Ok(())
        }
    }
}

#[test]
fn observed_page_preserves_the_original_limit_and_cursor() {
    let args = json!({"pagination":{"limit":10,"offset":20}});
    let args = args.as_object().unwrap();
    let mut page = json!({"items":[], "next_offset":null});
    assert!(page_ids(&page, args).unwrap().is_empty());
    page["next_offset"] = json!(30);
    assert!(page_ids(&page, args).is_err());
    page["items"] = json!(
        (0..10)
            .map(|_| json!({"id":Uuid::new_v4()}))
            .collect::<Vec<_>>()
    );
    assert_eq!(page_ids(&page, args).unwrap().len(), 10);
    page["next_offset"] = json!(10);
    assert!(page_ids(&page, args).is_err());
    page["next_offset"] = Value::Null;
    page["items"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":Uuid::new_v4()}));
    assert!(page_ids(&page, args).is_err());
    assert!(page_ids(&json!({"items":[{}],"next_offset":null}), args).is_err());
}
