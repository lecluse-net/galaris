//! Executor-owned progress. The Work and attempt are resolved from the
//! authenticated inference, never from tool arguments.
use super::inference::{WorkClaim, authorize_work};
use crate::app::harness::contracts::InferenceError;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub(crate) mod conversation;
pub(crate) mod amendment;
pub(crate) mod control;
pub(crate) mod external;
mod plan;
mod read;
use plan::Plan;
pub(super) use plan::blockers;
pub(crate) use read::{read, read_external, verify_read};

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"properties":{
        "plan":{"type":["object","null"],"description":"A milestone change (key, label, state, observation, required) or a list of changes under milestones. States: pending, doing, done, blocked, skipped (optional only)."},
        "expected_revision":{"type":["integer","null"],"description":"For intentional replacement or version checks."},
        "revision_reason":{"type":"string","default":""},
        "next_action":{"type":["string","null"]},
        "merge":{"type":"boolean","default":false}
    }})
}

pub(crate) async fn available(
    db: &mut Tx<'_>,
    claim: &WorkClaim,
    lease_token: Uuid,
) -> Result<bool, InferenceError> {
    match authorize_work(db, claim).await {
        Ok(active) => {
            Ok(active.lease_token == lease_token && active.lease_until > chrono::Utc::now())
        }
        Err(InferenceError::Forbidden) => Ok(false),
        Err(error) => Err(error),
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Arguments {
    plan: Option<Value>,
    expected_revision: Option<i64>,
    revision_reason: String,
    next_action: Option<String>,
    merge: bool,
}

fn proposed(
    args: &Arguments,
    revision: i64,
    saved: &Value,
    prior: Option<Plan>,
    notes: &mut Vec<String>,
) -> Result<Option<Value>, String> {
    let mut draft = args.plan.clone().unwrap_or_else(|| json!({}));
    if !draft.is_object() {
        return Err("Pass a plan object with a milestone key or a milestones list.".into());
    }
    if draft.get("next_action").is_none()
        && let Some(next) = &args.next_action
    {
        draft["next_action"] = json!(next)
    }
    if draft
        .get("schema_version")
        .is_some_and(|s| s != plan::VERSION)
    {
        return Err("Use the current work plan format.".into());
    }
    let revising = args.expected_revision.is_some() && !args.revision_reason.trim().is_empty();
    let replacement = args.expected_revision.is_some() && !args.merge;
    let candidate = if replacement {
        Plan::read(draft)?
    } else {
        Plan::merge(prior.clone(), &draft, revising, notes)?
    };
    let payload = json!(candidate);
    if payload == *saved {
        return Ok(None);
    }
    if args.expected_revision.is_some_and(|n| n != revision) {
        return Err("The plan changed. Use the work_plan and work_plan_revision in this receipt for a versioned update.".into());
    }
    if replacement
        && !revising
        && let Some(previous) = prior
    {
        candidate.protect(&previous)?
    }
    Ok(Some(payload))
}

pub(crate) async fn update(
    db: &mut Tx<'_>,
    claim: &WorkClaim,
    lease_token: Uuid,
    arguments: Map<String, Value>,
) -> Result<Value, InferenceError> {
    if !available(db, claim, lease_token).await? {
        return Err(InferenceError::Forbidden);
    }
    update_locked(db,claim.work_id,lease_token,arguments).await
}

async fn update_locked(db:&mut Tx<'_>,work_id:Uuid,lease_token:Uuid,arguments:Map<String,Value>)->Result<Value,InferenceError>{
    let args: Arguments = serde_json::from_value(Value::Object(arguments))
        .map_err(|_| InferenceError::InvalidRequest("invalid work_update arguments"))?;
    let (revision,raw,saved):(i32,Value,Value)=sqlx::query_as(
        "SELECT revision,COALESCE(data->'work_plan_revision','0'::jsonb),COALESCE(data->'work_plan','null'::jsonb)
         FROM public.work WHERE id=$1 AND lease_token=$2 AND lease_expires_at>clock_timestamp() FOR NO KEY UPDATE NOWAIT")
        .bind(work_id).bind(lease_token).fetch_optional(&mut **db).await
        .map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
    let Some(number) = raw
        .as_i64()
        .or_else(|| raw.as_str()?.parse().ok())
        .filter(|n| *n >= 0 && *n < i64::MAX)
    else {
        return Ok(
            json!({"status":"unavailable","notes":["The saved plan has an invalid revision."]}),
        );
    };
    let mut receipt = json!({"work_uri":format!("galaris://work/{}",work_id),"revision":revision,"work_plan_revision":number,"work_plan":saved});
    let prior = if saved.is_null() {
        None
    } else {
        let Ok(value) = Plan::read(saved.clone()) else {
            receipt["status"] = json!("unavailable");
            receipt["notes"] = json!(["The saved plan uses an unsupported format."]);
            return Ok(receipt);
        };
        Some(value)
    };
    let mut notes = Vec::new();
    let status = match proposed(&args, number, &saved, prior, &mut notes) {
        Err(note) => {
            notes.push(note);
            "unchanged"
        }
        Ok(None) if !notes.is_empty() => "unchanged",
        Ok(None) => "recorded",
        Ok(Some(payload)) => {
            let mut patch =
                json!({"work_plan_revision":number+1,"organization":"tracked","work_plan":payload});
            if args.expected_revision.is_some() && !args.revision_reason.trim().is_empty() {
                patch["work_plan_revision_reason"] = json!(
                    args.revision_reason.trim()
                );
            }
            let updated:i32=sqlx::query_scalar("UPDATE public.work SET data=data||$3::jsonb,
                revision=revision+1, updated_at=clock_timestamp()
                WHERE id=$1 AND lease_token=$2 AND lease_expires_at>clock_timestamp() RETURNING revision")
                .bind(work_id).bind(lease_token).bind(patch).fetch_optional(&mut **db).await
                .map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
            crate::core::websocket::notify(db, "task.update", None, json!({"id":work_id}))
                .await
                .map_err(|_| InferenceError::Storage)?;
            receipt["work_plan_revision"] = json!(number + 1);
            receipt["work_plan"] = payload;
            receipt["revision"] = json!(updated);
            "recorded"
        }
    };
    receipt["status"] = json!(status);
    receipt["notes"] = json!(notes);
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn change(
        saved: &Value,
        revision: i64,
        arguments: Value,
    ) -> Result<(Value, Vec<String>), String> {
        let args = serde_json::from_value(arguments).unwrap();
        let mut notes = Vec::new();
        let prior = if saved.is_null() {
            None
        } else {
            Some(Plan::read(saved.clone()).unwrap())
        };
        let payload = proposed(&args, revision, saved, prior, &mut notes)?;
        Ok((payload.unwrap_or_else(|| saved.clone()), notes))
    }
    #[test]
    fn work_tracking_merges_protects_completed_milestones_and_rejects_stale_replacements() {
        let (initial, notes) = change(
            &Value::Null,
            0,
            json!({"plan":{"milestones":[
            {"key":"inspect","state":"doing"},{"key":"report","state":"doing"},{"key":" "},
            {"key":"appendix","state":"blocked","required":false}]}}),
        )
        .unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(initial["milestones"][0]["state"], "pending");
        assert_eq!(initial["milestones"][1]["state"], "doing");
        assert_eq!(blockers(Some(&initial)), None);
        let (saved, _) =
            change(&initial, 1, json!({"plan":{"key":"report","state":"DONE"}})).unwrap();
        let (retry, _) = change(&saved, 2, json!({"plan":saved,"expected_revision":1})).unwrap();
        assert_eq!(retry, saved);
        let (replay, notes) = change(
            &saved,
            2,
            json!({"plan":{"key":"report","state":"blocked"}}),
        )
        .unwrap();
        assert_eq!(replay, saved);
        assert_eq!(notes.len(), 1);
        let (enriched, _) = change(
            &saved,
            2,
            json!({"plan":{"key":"report","observation":"Reviewed"}}),
        )
        .unwrap();
        assert_eq!(enriched["milestones"][1]["observation"], "Reviewed");
        let replacement = json!({"milestones":[{"key":"report","label":"Report","state":"blocked","observation":"Input missing"}]});
        assert!(
            change(
                &saved,
                2,
                json!({"plan":replacement,"expected_revision":1,"revision_reason":"Changed scope"})
            )
            .is_err()
        );
        assert!(change(&saved, 2, json!({"plan":replacement,"expected_revision":2})).is_err());
        let (revised, _) = change(
            &saved,
            2,
            json!({"plan":replacement,"expected_revision":2,"revision_reason":"Changed scope"}),
        )
        .unwrap();
        assert_eq!(
            blockers(Some(&revised)),
            Some(("Report: Input missing".into(), vec!["report".into()]))
        );
    }
    #[test]
    fn work_tracking_preserves_large_updates_and_opaque_references() {
        // Exactly 20,000 characters in the original Python wire format,
        // including spaces after separators and unescaped Unicode.
        let milestones: Vec<_> = (0..12).map(|i| json!({
            "key":format!("m{i}"),"label":"Check","observation":"é".repeat(1451),
            "state":if i < 3 { "blocked" } else { "done" }
        })).collect();
        let draft = json!({"expected_revision":0,"plan":{"milestones":milestones,"next_action":"x".repeat(988)}});
        let (saved, notes) = change(&Value::Null, 0, draft).unwrap();
        assert!(notes.is_empty());
        let (reason, keys) = blockers(Some(&saved)).unwrap();
        assert_eq!(keys, ["m0","m1","m2"]);
        assert!(reason.chars().count() > 4000);
        let (long, _) = change(&saved, 1, json!({"next_action":"x".repeat(4001)})).unwrap();
        assert_eq!(long["next_action"], "x".repeat(4001));
        let milestones = (0..24)
            .map(|i| {
                json!({
                    "key":format!("Key {i}"), "label":"Record", "observation":"a".repeat(3000),
                    "resource_refs":["opaque", &"x".repeat(2100)],
                    "state":"doing"
                })
            })
            .collect::<Vec<_>>();
        let (large, _) = change(
            &Value::Null,
            0,
            json!({"expected_revision":0,"plan":{"milestones":milestones}}),
        )
        .unwrap();
        assert_eq!(large["milestones"].as_array().unwrap().len(), 24);
        assert_eq!(large["milestones"][23]["resource_refs"][0], "opaque");
        let (merged, _) =
            change(&Value::Null, 0, json!({"plan":{"milestones":milestones}})).unwrap();
        assert_eq!(merged["milestones"].as_array().unwrap().len(), 24);
        let (updated, _) = change(&saved, 1, json!({"plan":{"key":"m0","state":"done"}})).unwrap();
        assert_eq!(blockers(Some(&updated)).unwrap().1, ["m1","m2"]);

        for milestones in [
            json!([{"key":"check","label":"Check","state":"skipped"}]),
            json!([{"key":"check","label":"Check"},{"key":"check","label":"Again"}]),
        ]{
            assert!(change(&Value::Null,0,json!({"expected_revision":0,"plan":{"milestones":milestones}})).is_err());
        }
    }
}
