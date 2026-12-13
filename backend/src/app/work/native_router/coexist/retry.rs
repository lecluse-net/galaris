//! Reopen a failed tree atomically. Completed steps and effect journals
//! remain authoritative even when a closing report needs regeneration.
use super::*;

#[derive(sqlx::FromRow)]
struct Node {
    id: Uuid,
    parent_id: Option<Uuid>,
    status: String,
    data: Value,
    plan: Option<Value>,
    failed_reasoning: bool,
    leased: bool,
    last_phase: Option<String>,
}

impl Node {
    fn blocked(&self) -> bool {
        self.status == "SUCCESS"
            && self.data["plan_skipped"] != true
            && self.data["objective_blocker"]
                .as_str()
                .is_some_and(|v| !v.trim().is_empty())
            && !self.data["awaiting_reply"].is_object()
    }
    fn step(&self) -> Option<usize> {
        self.data["plan_step"].as_u64().map(|n| n as usize)
    }
}

fn prepare(data: &mut Value) -> Result<(), LaunchError> {
    let checkpoint = &mut data["_agent_run_checkpoint"];
    match checkpoint["driver_code"].as_str() {
        Some("internal") => {
            checkpoint["status"] = "interrupted".into();
            checkpoint["result"] = Value::Null;
        }
        Some("claude_embedded")
            if checkpoint["data"]["format"] == "galaris.claude-effects/v1"
                && checkpoint["data"]["effects"]
                    .as_array()
                    .is_some_and(|items| {
                        items.iter().all(|effect| effect["status"] == "rejected")
                    }) =>
        {
            checkpoint["status"] = "interrupted".into();
            checkpoint["result"] = Value::Null;
        }
        Some(crate::app::harnesses::external::DRIVER) => {
            if checkpoint["data"]["version"] != 1
                || checkpoint["data"]["run_context"].is_null()
                || checkpoint["runtime_run_id"]
                    .as_str()
                    .is_none_or(|s| s.len() != 64)
            {
                return Err(LaunchError::Conflict);
            }
            data["_agent_run_retry_checkpoint"] = checkpoint.take();
            let map = data.as_object_mut().unwrap();
            map.remove("_agent_run_checkpoint");
            map.remove("_agent_run_identity");
            map.remove("authorization_requests");
        }
        _ => {}
    }
    Ok(())
}

pub(in crate::app::work::native_router) async fn retry(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(command): Json<WorkCommand>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let global = lock_scope(&mut tx, &actor, &[EDIT], &headers).await?;
    let scope = Scope {
        user: actor.user.id,
        global,
    };
    let (active, revision, native) = lock_status(&mut tx, scope, id, &headers).await?;
    let conflict = || map_error(LaunchError::Conflict, &headers);
    if command.expected_revision < 1 {
        return Err(invalid_query(&headers));
    }
    if active || native || revision != command.expected_revision {
        return Err(conflict());
    }
    let tree = lock_tree(&mut tx, id, &headers).await?;
    let mut nodes=sqlx::query_as::<_,Node>("SELECT w.id,w.parent_id,w.status::text,w.plan,
        coalesce(w.data,'{}') AS data, w.lease_token IS NOT NULL leased,
        coalesce(w.last_error LIKE '%ReasoningDegenerationError%',false) OR
          coalesce(w.execution_result#>'{metadata,reasoning_recovery_exhausted}'='true'::jsonb,false) AS failed_reasoning,
        (SELECT a.phase FROM public.work_attempts a WHERE a.work_id=w.id ORDER BY a.attempt_number DESC LIMIT 1) last_phase
        FROM public.work w WHERE w.id=ANY($1) ORDER BY w.id<>$2,w.id")
        .bind(&tree).bind(id).fetch_all(&mut *tx).await?;
    let root = nodes.first().ok_or_else(conflict)?;
    if root.leased || !(root.status == "ERROR" || root.blocked()) {
        return Err(conflict());
    }
    let clarify = root.data["organization"] == "clarify";
    let recovery = root.data["delivery_recovery"].clone();
    let delivery = recovery["status"] == "ready";
    let mut wake = id;
    let plan = root.plan.is_some() && !clarify && !delivery;
    let mut closing = std::collections::BTreeSet::new();
    if delivery {
        wake = recovery["child_work_id"]
            .as_str()
            .and_then(|v| v.parse().ok())
            .ok_or_else(conflict)?;
        if root.status != "ERROR"
            || recovery["tool"] != "messenger_room_send_file"
            || !nodes
                .iter()
                .any(|n| n.id == wake && n.parent_id == Some(id))
            || ["filename", "destination"]
                .iter()
                .any(|k| recovery[*k].as_str().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(conflict());
        }
        nodes.retain(|n| n.id == id || n.id == wake);
    } else if plan {
        for index in 0..nodes.len() {
            let Some(mut outline) = nodes[index].plan.clone() else {
                continue;
            };
            let failed = outline
                .as_object_mut()
                .ok_or_else(conflict)?
                .remove("failure_work_id");
            let steps = outline["steps"].as_array().ok_or_else(conflict)?;
            let mut cursor = steps.len();
            let mut seen = std::collections::BTreeSet::new();
            for child in nodes
                .iter()
                .filter(|n| n.parent_id == Some(nodes[index].id))
            {
                let Some(step) = child.step() else { continue };
                seen.insert(step);
                if failed.is_some()
                    && steps
                        .get(step)
                        .is_some_and(|s| s["run_after_failure"] == true)
                {
                    closing.insert(child.id);
                }
                if child.status != "SUCCESS"
                    || child.blocked()
                    || closing.contains(&child.id)
                    || failed == Some(json!(child.id))
                {
                    cursor = cursor.min(step);
                }
            }
            outline["cursor"] = json!((0..cursor).find(|n| !seen.contains(n)).unwrap_or(cursor));
            nodes[index].plan = Some(outline);
        }
    } else {
        nodes.truncate(1);
    }
    for mut node in nodes {
        if node.leased
            || !matches!(node.status.as_str(), "ERROR" | "SUCCESS")
            || !node.data.is_object()
        {
            return Err(conflict());
        }
        let rerun_closing =
            closing.contains(&node.id) && node.status == "SUCCESS" && !node.blocked();
        if !delivery && node.status == "SUCCESS" && !node.blocked() && !rerun_closing {
            continue;
        }
        let data = &mut node.data;
        let hold = plan && node.id != id || delivery && node.id == id;
        let phase = if delivery {
            data["delivery_recovery"] = recovery.clone();
            data["delivery_recovery"]["status"] = "running".into();
            if node.id == wake {
                data["artifact_policy"] = "final".into();
                data["delivery_policy"] = "required".into();
                data["plan_tools"] = json!(["messenger_room_send_file"]);
                let prior = data["plan_context"].as_str().unwrap_or("").trim();
                data["plan_context"]=format!("{prior}\n\n<delivery_recovery>\nThe server verified that the final file already exists. Do not recreate, edit, inspect, or rediscover it. Perform exactly one delivery call and then report its recorded result.\nTool: messenger_room_send_file\nRoom: {}\nFilename: {}\n</delivery_recovery>",
                    recovery["destination"].as_str().unwrap().trim(),recovery["filename"].as_str().unwrap().trim()).trim().into();
                "DISPATCH"
            } else {
                "PLAN"
            }
        } else if clarify {
            if node.status != "ERROR" {
                return Err(conflict());
            }
            "CREATE"
        } else {
            if node.failed_reasoning {
                data["reasoning_recovery_requested"] = true.into();
            }
            let map = data.as_object_mut().unwrap();
            if rerun_closing {
                map.remove("_agent_run_checkpoint");
            }
            if plan {
                map.remove("plan_skipped");
                map.remove("plan_skipped_after_work_id");
            }
            map.remove("objective_blocker");
            if data.get("_agent_run_checkpoint").is_some() {
                prepare(data).map_err(|e| map_error(e, &headers))?;
            }
            if node.plan.is_some()
                || !plan && node.status == "ERROR" && node.last_phase.as_deref() == Some("PLAN")
            {
                "PLAN"
            } else {
                "DISPATCH"
            }
        };
        if hold {
            data["pause_reasons"] = json!(["plan"]);
        } else {
            data.as_object_mut().unwrap().remove("pause_reasons");
        }
        sqlx::query("UPDATE public.work SET status=$2::workstatus,paused=$3,plan=$4,data=$5,
            effort=CASE WHEN $7 THEN 'standard' ELSE effort END,
            execution_result=NULL,feedback=NULL,last_error=NULL,next_attempt_at=NULL,
            consecutive_failures=0,cancel_requested=false,updated_by=$6,updated_at=clock_timestamp(),
            revision=revision+1 WHERE id=$1")
            .bind(node.id).bind(phase).bind(hold).bind(node.plan).bind(&*data).bind(scope.user)
            .bind(delivery && node.id==wake).execute(&mut *tx).await?;
        notify(&mut tx, "task.update", None, json!({"id":node.id})).await?;
    }
    notify(&mut tx, "task.wake", None, json!({"id":wake})).await?;
    let work = work_projection(&mut tx, scope.user, global, id, &headers).await?;
    tx.commit().await?;
    Ok(Json(work))
}

#[test]
fn retry_preserves_uncertain_effects() {
    let mut data = json!({"_agent_run_checkpoint":{"driver_code":"internal","status":"failed",
        "result":"failed","data":{"effects":[{"status":"uncertain"}]}}});
    prepare(&mut data).unwrap();
    let checkpoint = &data["_agent_run_checkpoint"];
    assert_eq!(checkpoint["status"], "interrupted");
    assert!(checkpoint["result"].is_null());
    assert_eq!(checkpoint["data"]["effects"][0]["status"], "uncertain");
}
