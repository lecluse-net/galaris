//! Recheck the detached capture at enqueue and the active lease before every send.
use super::super::interactive::Request;
use super::*;
use crate::app::lab::datasets::runs::binding_model;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

const CHANGED: &str = "Model binding changed after capture; create a new benchmark";

#[derive(Serialize, Deserialize)]
struct Proof {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interactive: Option<Request>,
    id: Uuid,
    run: Uuid,
    token: Uuid,
    requester: i32,
    model: i32,
    binding: String,
    mechanism: String,
    judgment: bool,
    decision: bool,
    generation: bool,
    correlation_ref: String,
}

fn purpose(mechanism: &str, judgment: bool, output: &Output) -> &'static str {
    if judgment {
        return "lab.mechanism_judge";
    }
    match mechanism {
        "dispatcher" => "lab.dispatcher_judge",
        "memory_extraction" => "dream.memory_extraction",
        "topic_classification" => match output {
            Output::Decision { questions } if questions.contains_key("continuity") => {
                "dream.topic_continuity"
            }
            Output::Json { schema, .. }
                if schema["properties"].get("same_topic_probability").is_some() =>
            {
                "dream.topic_continuity"
            }
            Output::Json { schema, .. } if schema["properties"].get("title").is_some() => {
                "dream.topic_creation"
            }
            _ => "dream.topic_reuse",
        },
        _ => "lab.mechanism_run",
    }
}

fn correlation(run: &RunClaim) -> Option<String> {
    if let Some(editor) = &run.interactive {
        return Some(format!(
            "lab://{}/{}/{}",
            editor.subject.phase(),
            run.run_id,
            run.token
        ));
    }
    let subject = match run.phase.as_str() {
        "judgment" => format!("judge/{}/{}", run.campaign_id?, run.result_id?),
        "execution" => {
            let case = run.case_snapshot.as_ref()?;
            let id = Uuid::parse_str(case["id"].as_str()?).ok()?;
            format!(
                "candidate/{}/{}",
                id,
                case["repetition"].as_i64().unwrap_or(1)
            )
        }
        _ => return None,
    };
    Some(format!("lab://run/{}/{subject}/{}", run.run_id, run.token))
}

fn read_proof(authority: &InferenceAuthority) -> Option<Proof> {
    serde_json::from_value(authority.origin_claim.clone()?).ok()
}

pub(crate) fn owns_inference(
    id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> bool {
    let Some(proof) = read_proof(authority) else {
        return false;
    };
    let expected_purpose = if let Some(editor) = &proof.interactive {
        let phase = editor.subject.phase();
        if proof.judgment
            || proof.correlation_ref != format!("lab://{phase}/{}/{}", proof.run, proof.token)
        {
            return false;
        }
        if let Some(purpose) = editor.subject.purpose() {
            if proof.generation || !matches!(request.output, Output::Json { .. }) {
                return false;
            }
            purpose
        } else {
            purpose(&proof.mechanism, false, &request.output)
        }
    } else {
        let phase = if proof.judgment { "judge" } else { "candidate" };
        if !proof
            .correlation_ref
            .starts_with(&format!("lab://run/{}/{phase}/", proof.run))
            || !proof
                .correlation_ref
                .ends_with(&format!("/{}", proof.token))
        {
            return false;
        }
        purpose(&proof.mechanism, proof.judgment, &request.output)
    };
    proof.id == id
        && request.run_id == id
        && !id.is_nil()
        && !proof.run.is_nil()
        && !proof.token.is_nil()
        && request.origin == InferenceOrigin::Standalone
        && request.llm_id == proof.model
        && proof.model > 0
        && proof.decision == matches!(request.output, Output::Decision { .. })
        && (!proof.judgment || matches!(request.output, Output::Json { .. }))
        && request.purpose == expected_purpose
        && authority.source_kind.as_deref() == Some("lab_run")
        && authority.source_id.as_ref() == Some(&proof.run.to_string())
        && authority.requester_user_id == Some(proof.requester)
        && proof.requester > 0
        && !authority.authenticated_direct
        && !authority.manual_driver
        && !authority.messenger_origin
        && authority.work_gateway.is_none()
        && authority.profile_fallback.is_none()
}

pub(crate) async fn authorize_inference(
    db: &mut PgConnection,
    id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<bool, sqlx::Error> {
    if !owns_inference(id, request, authority) {
        return Ok(false);
    }
    let Some(proof) = read_proof(authority) else {
        return Ok(false);
    };
    if let Some(editor) = &proof.interactive {
        if !editor
            .authorized(
                db,
                &proof.mechanism,
                proof.requester,
                proof.model,
                proof.generation,
            )
            .await?
        {
            return Ok(false);
        }
    } else if !owns_run(db, &proof).await? {
        return Ok(false);
    }
    let mechanism = if proof.decision {
        &proof.mechanism
    } else {
        "judge"
    };
    let model = binding_model(db, proof.model, mechanism)
        .await
        .map_err(|_| sqlx::Error::Protocol("Lab model lookup failed".into()))?;
    Ok(model.is_some_and(|(current, native)| {
        (!proof.decision || native) && current["binding"] == proof.binding
    }))
}

async fn owns_run(db: &mut PgConnection, proof: &Proof) -> Result<bool, sqlx::Error> {
    if !super::super::owns(db, proof.run, proof.token).await?
        || super::super::access::budget_user(db, proof.run).await? != Some(proof.requester)
    {
        return Ok(false);
    }
    let scope =
        sqlx::query_as::<_, (Option<String>, Option<i32>)>(include_str!("binding/scope.sql"))
            .bind(proof.run)
            .bind(&proof.mechanism)
            .bind(proof.judgment)
            .bind(proof.model)
            .bind(&proof.binding)
            .bind(&proof.correlation_ref)
            .bind(proof.generation)
            .fetch_optional(&mut *db)
            .await?;
    let Some((action, agent)) = scope else {
        return Ok(false);
    };
    if let Some(action) = action
        && !super::super::access::authorized(db, agent, &action).await?
    {
        return Ok(false);
    }
    Ok(true)
}

struct Model {
    id: i32,
    binding: String,
    decision: bool,
}

async fn checked(
    db: &mut PgConnection,
    id: i32,
    frozen: &Value,
    mechanism: &str,
) -> Result<Model, String> {
    let (live, decision) = binding_model(db, id, mechanism)
        .await
        .map_err(|_| STORAGE)?
        .ok_or("Frozen Lab model is no longer available")?;
    let binding = frozen["binding"].as_str().ok_or(CHANGED)?;
    if frozen["id"] != id || live["binding"] != binding {
        return Err(CHANGED.into());
    }
    Ok(Model {
        id,
        binding: binding.to_owned(),
        decision,
    })
}

async fn models(db: &mut PgConnection, run: &RunClaim) -> Result<(Model, Option<Model>), String> {
    if run.phase == "judgment" {
        let frozen = &run.judgment_configuration.as_ref().ok_or(CHANGED)?["model"];
        return Ok((
            checked(db, run.judge_llm_id.ok_or(CHANGED)?, frozen, "judge").await?,
            None,
        ));
    }
    let chat_only = run
        .interactive
        .as_ref()
        .is_some_and(|editor| editor.subject.purpose().is_some());
    let mechanism = if chat_only || (run.phase == "expected" && run.mechanism == "dispatcher") {
        "judge"
    } else {
        &run.mechanism
    };
    let mut primary = checked(
        db,
        run.llm_id.ok_or(CHANGED)?,
        run.llm_snapshot.as_ref().ok_or(CHANGED)?,
        mechanism,
    )
    .await?;
    if chat_only {
        primary.decision = false;
    }
    let generation = if primary.decision
        && matches!(
            run.mechanism.as_str(),
            "topic_classification" | "memory_extraction"
        ) {
        let frozen = &run.configuration_snapshot["generation_llm_snapshot"];
        let id = frozen["id"]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(CHANGED)?;
        Some(checked(db, id, frozen, "judge").await?)
    } else {
        None
    };
    Ok((primary, generation))
}

pub(in crate::app::lab::worker) async fn validate_binding(
    state: &AppState,
    run: &RunClaim,
) -> Result<bool, String> {
    let mut db = state.pool.acquire().await.map_err(|_| STORAGE)?;
    Ok(models(&mut db, run).await?.0.decision)
}

pub(super) async fn prepare(
    db: &mut PgConnection,
    run: &RunClaim,
    request: &mut InferenceRequest,
) -> Result<(Value, InferenceAuthority), String> {
    let requester = if run.interactive.is_some() {
        run.created_by.ok_or("Missing Lab editor")?
    } else {
        if !super::super::owns(db, run.run_id, run.token)
            .await
            .map_err(|_| STORAGE)?
        {
            return Err("Lab lease is no longer active".into());
        }
        super::super::access::budget_user(db, run.run_id)
            .await
            .map_err(|_| STORAGE)?
            .ok_or("Missing Lab requester")?
    };
    let (primary, generation) = models(db, run).await?;
    let decision = matches!(request.output, Output::Decision { .. });
    if decision && !primary.decision {
        return Err(CHANGED.into());
    }
    let use_generation = !decision && generation.is_some();
    let model = if decision {
        primary
    } else {
        generation.unwrap_or(primary)
    };
    let judgment = run.phase == "judgment";
    request.llm_id = model.id;
    if let Some(editor) = &run.interactive
        && !editor
            .admit(db, &run.mechanism, requester, model.id, use_generation)
            .await
            .map_err(|_| STORAGE)?
    {
        return Err("Lab editor admission denied".into());
    }
    request.purpose = run
        .interactive
        .as_ref()
        .and_then(|editor| editor.subject.purpose())
        .unwrap_or_else(|| purpose(&run.mechanism, judgment, &request.output))
        .to_owned();
    InferenceFacade::validate(request).map_err(|_| "Invalid Lab inference request")?;
    let proof = Proof {
        interactive: run.interactive.clone(),
        id: request.run_id,
        run: run.run_id,
        token: run.token,
        requester,
        model: model.id,
        binding: model.binding,
        mechanism: run.mechanism.clone(),
        judgment,
        decision,
        generation: use_generation,
        correlation_ref: correlation(run).ok_or("Invalid Lab claim")?,
    };
    let mut stored = serde_json::to_value(&*request).map_err(|_| STORAGE)?;
    stored["correlation_ref"] = json!(proof.correlation_ref);
    if decision {
        let route =
            inference::model_admission::decision::resolve_lab_in(db, requester, model.id, run.run_id)
                .await
                .map_err(|_| STORAGE)?
                .ok_or("Lab decision model is unavailable")?;
        stored[inference::PROFILE_BINDING] = json!(route);
    }
    let authority = InferenceAuthority {
        requester_user_id: Some(requester),
        source_kind: Some("lab_run".into()),
        source_id: Some(run.run_id.to_string()),
        origin_claim: Some(json!(proof)),
        ..Default::default()
    };
    Ok((stored, authority))
}

#[cfg(test)]
#[path = "../../tests/worker/inference/binding/mod.rs"]
mod tests;
