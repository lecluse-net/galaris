//! Durable Python activity intent and result integration. Networking is
//! delegated to the existing isolated runner reconciliation port.

use galaris_database::{Error, PgConnection, PgPool, Row, query, query_scalar};
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use crate::execution_plan::Plan;
use crate::execution_run::{PROFILE, digest, enqueue, event};
use crate::remote_python::{Fault, canonical_id};
use crate::remote_python_activity::{Step, Target};

fn invocation_id(occurrence: &str) -> Option<String> {
    if !canonical_id(occurrence) {
        return None;
    }
    let compact: String = occurrence.chars().filter(|ch| *ch != '-').collect();
    let mut namespace = [0; 16];
    for (index, byte) in namespace.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&compact[index * 2..index * 2 + 2], 16).ok()?;
    }
    // RFC UUID v5 is the already-published invocation identity, not an
    // integrity hash or a credential.
    let mut sha = Sha1::new();
    sha.update(namespace);
    sha.update(b"activity");
    let mut uuid = sha.finalize();
    uuid[6] = uuid[6] & 0x0f | 0x50;
    uuid[8] = uuid[8] & 0x3f | 0x80;
    let mut encoded = String::new();
    for (index, byte) in uuid[..16].iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            encoded.push('-');
        }
        use std::fmt::Write as _;
        let _ = write!(encoded, "{byte:02x}");
    }
    Some(encoded)
}

pub(crate) async fn stage(
    db: &mut PgConnection,
    occurrence: &str,
    runner: &str,
    inputs: Map<String, Value>,
    baseline: &Value,
    alias: Option<&str>,
) -> Result<(), Error> {
    let invocation = invocation_id(occurrence)
        .ok_or_else(|| Error::Protocol("invalid Python occurrence ID".into()))?;
    let created: String = query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"+00:00\"')",
    ).fetch_one(&mut *db).await?;
    let mut handles = Map::new();
    if let Some(alias) = alias {
        let handle: String = query_scalar("SELECT gen_random_uuid()::text")
            .fetch_one(&mut *db)
            .await?;
        handles.insert(alias.into(), Value::String(handle));
    }
    let data = json!({
        "integration_baseline": baseline,
        "input_files": [],
        "code_jobs":{"activity":{"id":invocation,"runner":runner,"created":created,"submitted":false,
             "values":{"input":inputs,"input_files":[],"output":{},"output_files":[]},"handles":handles}}
    });
    query("UPDATE public.process_node_runs SET status='waiting',started_at=clock_timestamp(),context=context||$2
           WHERE id=$1::text::uuid AND status='ready'")
        .bind(occurrence).bind(data).execute(&mut *db).await?;
    query(
        "INSERT INTO public.process_node_attempts (id,node_run_id,number,status,input)
            VALUES (gen_random_uuid(),$1::text::uuid,1,'intent',$2)",
    )
    .bind(occurrence)
    .bind(Value::Object(inputs))
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn pending(
    pool: &PgPool,
    run: &str,
    lease: &str,
) -> Result<Option<Target>, Error> {
    let occurrence: Option<String> = query_scalar(
        "SELECT n.id::text FROM public.process_node_runs n JOIN public.process_runs r ON r.id=n.run_id
         WHERE r.id=$1::text::uuid AND r.engine_metadata#>>'{native,lease}'=$2
            AND n.status IN ('waiting','cancelling') AND n.context#>'{code_jobs,activity}' IS NOT NULL",
    ).bind(run).bind(lease).fetch_optional(pool).await?;
    Ok(occurrence.map(|occurrence_id| Target {
        run_id: run.into(),
        occurrence_id,
        lease: Some(lease.into()),
    }))
}

pub(crate) async fn defer(db: &mut PgConnection, run: &str, delay_ms: i32) -> Result<(), Error> {
    query(
        "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',
             ((engine_metadata->'native')-'lease'-'lease_until')||jsonb_build_object(
                'next_step_at',clock_timestamp()+make_interval(secs=>$2::integer / 1000.0)))
           WHERE id=$1::text::uuid",
    )
    .bind(run)
    .bind(delay_ms)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn release(db: &mut PgConnection, run: &str) -> Result<(), Error> {
    query(
        "UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,'{native}',
             (engine_metadata->'native')-'lease'-'lease_until'-'next_step_at')
           WHERE id=$1::text::uuid",
    )
    .bind(run)
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn apply(
    db: &mut PgConnection,
    target: &Target,
    result: Step,
) -> Result<(), Error> {
    // Re-read after the network boundary under the same lease. This locks
    // the run before the attempt/occurrence and invalidates late replies
    // if a replacement worker already owns the marking.
    let Some(run) = query(
        "SELECT status,error_code,data,data_revision,execution_state,engine_metadata,
                launch_snapshot#>'{definition,graph}' AS graph
         FROM public.process_runs WHERE id=$1::text::uuid AND deleted_at IS NULL
            AND status IN ('running','cancelling') AND engine_metadata#>>'{native,execution_profile}'=$3
            AND engine_metadata#>>'{native,lease}'=$2
            AND (engine_metadata#>>'{native,lease_until}')::timestamptz>clock_timestamp() FOR UPDATE",
    ).bind(&target.run_id).bind(&target.lease).bind(PROFILE).fetch_optional(&mut *db).await? else {
        return Ok(());
    };
    let Some(node) = query(
        "SELECT node_key,admission_order,context FROM public.process_node_runs WHERE id=$1::text::uuid
           AND run_id=$2::text::uuid AND status IN ('waiting','cancelling') FOR UPDATE",
    ).bind(&target.occurrence_id).bind(&target.run_id).fetch_optional(&mut *db).await? else {
        return release(db, &target.run_id).await;
    };
    let status: &str = run.try_get("status")?;
    let context: Value = node.try_get("context")?;
    let job = &context["code_jobs"]["activity"];
    let remote_status = job["status"].as_str();
    let stopped =
        job["stopped"] == true && matches!(remote_status, Some("success" | "error" | "cancelled"));
    if status == "cancelling" {
        let code: Option<String> = run.try_get("error_code")?;
        return if stopped {
            finish_stop(db, &target.run_id, code.as_deref()).await
        } else {
            defer(db, &target.run_id, 450).await
        };
    }
    if stopped {
        if remote_status != Some("success") {
            return finish_stop(db, &target.run_id, Some("isolated_code_failed")).await;
        }
        let frozen: Value = run.try_get("graph")?;
        let key: &str = node.try_get("node_key")?;
        let receipt = &job["result"];
        let Some(plan) = Plan::from_frozen(&frozen) else {
            return finish_stop(db, &target.run_id, Some("invalid_launch_snapshot")).await;
        };
        let Some((output, successor, flow)) = plan.python_output(key, receipt) else {
            return finish_stop(db, &target.run_id, Some("invalid_activity_output")).await;
        };
        let mut data: Value = run.try_get("data")?;
        let Some(values) = data.as_object_mut() else {
            return finish_stop(db, &target.run_id, Some("invalid_native_frontier")).await;
        };
        for (name, value) in &output {
            if values.get(name) != context["integration_baseline"].get(name)
                && values.get(name) != Some(value)
            {
                return finish_stop(db, &target.run_id, Some("activity_data_conflict")).await;
            }
        }
        let previous = values.clone();
        values.extend(output.clone());
        if !serde_json::to_vec(&data).is_ok_and(|bytes| bytes.len() <= 2_000_000) {
            return finish_stop(db, &target.run_id, Some("invalid_activity_output")).await;
        }
        let command = format!("activity:{}", target.occurrence_id);
        let mut state: Value = run.try_get("execution_state")?;
        let mut engine: Value = run.try_get("engine_metadata")?;
        let revision: i32 = run.try_get("data_revision")?;
        state["integrations"][&command] = json!(digest(
            &json!({"changes":output,"files":[],"remove":[],"files_mode":"append"})
        )?);
        state["integration_results"][&command] = json!({"revision":revision+1});
        for (name, value) in &output {
            query("INSERT INTO public.process_variable_changes (run_id,occurrence_id,name,origin,previous,value)
                   VALUES ($1::text::uuid,$2::text::uuid,$3,'run',$4,$5)")
                .bind(&target.run_id).bind(&target.occurrence_id).bind(name).bind(previous.get(name))
                .bind(value).execute(&mut *db).await?;
            state["data_writers"][name] = json!(target.occurrence_id);
        }
        let output = Value::Object(output);
        query("UPDATE public.process_node_attempts SET status='completed',finished_at=clock_timestamp(),
               receipt=CASE WHEN status='intent' THEN $2::jsonb
                   ELSE jsonb_build_object('broker', receipt-'arguments'-'reply', 'output', $2::jsonb) END
               WHERE node_run_id=$1::text::uuid AND number=1 AND status IN ('intent','broker_acknowledged')")
            .bind(&target.occurrence_id).bind(&output).execute(&mut *db).await?;
        query("UPDATE public.process_node_runs SET status='success',output=$2,finished_at=clock_timestamp()
               WHERE id=$1::text::uuid")
            .bind(&target.occurrence_id).bind(&output).execute(&mut *db).await?;
        let order: i64 = node.try_get("admission_order")?;
        enqueue(
            db,
            &target.run_id,
            successor,
            order + 1,
            Some((&target.occurrence_id, flow)),
        )
        .await?;
        event(
            db,
            &target.run_id,
            &format!("node:{}:success", target.occurrence_id),
            "native",
            "node.completed",
            json!({"node":key,"occurrence":target.occurrence_id}),
        )
        .await?;
        let native = engine["native"]
            .as_object_mut()
            .expect("claimed native Process state");
        native.remove("lease");
        native.remove("lease_until");
        native.remove("next_step_at");
        let sequence = native
            .get("sequence")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        native.insert("sequence".into(), json!(sequence + 1));
        native.insert("frontier_sequence".into(), json!(order + 1));
        query("UPDATE public.process_runs SET data=$2,data_revision=data_revision+1,execution_state=$3,
                    engine_metadata=$4 WHERE id=$1::text::uuid")
            .bind(&target.run_id).bind(data).bind(state).bind(engine).execute(db).await?;
        return Ok(());
    }
    // Unknown or protocol failures do not prove physical stop. Pin the
    // failure and request DELETE of the original invocation before ending.
    let failure = match result {
        Step::Unsupported => Some("invalid_activity_output"),
        Step::Fault {
            code: Fault::RemotePythonUnavailable,
            ..
        } => None,
        Step::Fault {
            code,
            retryable: false,
        } => Some(match code {
            Fault::RemotePythonTimeout => "remote_python_timeout",
            Fault::IsolatedCodeFailed => "isolated_code_failed",
            _ => "remote_python_protocol",
        }),
        _ => None,
    };
    if let Some(code) = failure {
        start_stop(db, &target.run_id, Some(code)).await?;
    }
    defer(db, &target.run_id, 350).await
}

pub(crate) async fn start_stop(
    db: &mut PgConnection,
    run: &str,
    failure: Option<&str>,
) -> Result<(), Error> {
    query(
        "UPDATE public.process_node_runs SET status='cancelling'
           WHERE run_id=$1::text::uuid AND status='waiting'",
    )
    .bind(run)
    .execute(&mut *db)
    .await?;
    query("UPDATE public.process_runs SET status='cancelling',error_code=$2,
             engine_metadata=jsonb_set(engine_metadata,'{native}',((engine_metadata->'native')-'next_step_at')
               ||'{\"cancel_requested\":true,\"status\":\"cancelling\"}')
           WHERE id=$1::text::uuid").bind(run).bind(failure).execute(&mut *db).await?;
    event(
        db,
        run,
        "engine:cancel:requested",
        "galaris",
        "engine.cancel.requested",
        json!({"from":"running","to":"cancelling","accepted":true}),
    )
    .await
}

pub(crate) async fn finish_stop(
    db: &mut PgConnection,
    run: &str,
    failure: Option<&str>,
) -> Result<(), Error> {
    let status = if failure.is_some() {
        "error"
    } else {
        "cancelled"
    };
    query("UPDATE public.process_node_attempts a SET status=$2,finished_at=clock_timestamp(),error=$3,
                  receipt=a.receipt-'arguments'-'reply'
            FROM public.process_node_runs n WHERE n.run_id=$1::text::uuid AND a.node_run_id=n.id
                AND a.status IN ('intent','broker_ready','started','broker_returned','broker_acknowledged')")
        .bind(run).bind(if failure.is_some() {"failed"} else {"cancelled"}).bind(failure).execute(&mut *db).await?;
    query(
        "UPDATE public.process_node_runs SET status=$2,finished_at=clock_timestamp()
           WHERE run_id=$1::text::uuid AND status IN ('ready','waiting','cancelling')",
    )
    .bind(run)
    .bind(status)
    .execute(&mut *db)
    .await?;
    query("UPDATE public.process_start_jobs SET status=$2,locked_at=NULL WHERE run_id=$1::text::uuid AND status='pending'")
        .bind(run).bind(if failure.is_some() {"failed"} else {"cancelled"}).execute(&mut *db).await?;
    query("UPDATE public.process_runs SET status=$2,output=NULL,finished_at=clock_timestamp(),error_code=$3,
               error_message=CASE WHEN $3::text IS NULL THEN NULL ELSE 'The isolated BPMN activity failed' END,
               engine_metadata=jsonb_set(engine_metadata,'{native}',((engine_metadata->'native')-'lease'-'lease_until'-'next_step_at')
                    ||jsonb_build_object('status',$2::text))
           WHERE id=$1::text::uuid")
        .bind(run).bind(status).bind(failure).execute(&mut *db).await?;
    let event_type = if failure.is_some() {
        "engine.snapshot"
    } else {
        "engine.cancel.confirmed"
    };
    event(
        db,
        run,
        "engine:stop:confirmed",
        "galaris",
        event_type,
        json!({"to":status,"accepted":true}),
    )
    .await
}
