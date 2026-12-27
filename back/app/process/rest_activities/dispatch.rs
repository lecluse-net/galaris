use super::*;
use crate::app::process::{native_launch, scheduled_admission::visible_definition};

pub(super) struct SendOnce {
    run: Uuid,
    id: Uuid,
    token: String,
    request: rest::Prepared,
}

async fn allowed(tx: &mut Tx<'_>, row: &Activity) -> Result<bool, sqlx::Error> {
    if row.snapshot["rest_then_work"] == true {
        let Some(user) = row.requester else {
            return Ok(false);
        };
        let Ok(role) = serde_json::from_value(row.snapshot["http_role_id"].clone()) else {
            return Ok(false);
        };
        if row.snapshot["native_work_requester"] != user
            || !native_launch::work_allowed(tx, row.agent, user, role).await?
        {
            return Ok(false);
        }
    }
    if row.requester.is_some() && row.snapshot["mcp_rest"].is_null() {
        return native_launch::still_allowed(tx, row.run, &row.snapshot, false).await;
    }
    let Some(def) = visible_definition(
        tx,
        row.agent,
        row.definition,
        row.snapshot["scheduled_by_agent"] == true,
    )
    .await?
    else {
        return Ok(false);
    };
    Ok(def.engine == "galaris" && def.xml.is_some() && row.snapshot["workflow_id"] == def.workflow)
}

pub(super) async fn prepare(
    tx: &mut Tx<'_>,
    row: &Activity,
    node: &Value,
    key: Option<&Encryption>,
) -> Transition {
    let config = &node["config"];
    let Some(service) = config["service_code"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(Err("invalid_rest_service"));
    };
    if row.snapshot.get("authorization_permit").is_some()
        || row.receipt.as_object().is_none_or(|o| o.len() != 1)
        || !row.receipt["request"].is_object()
        || !request::matches(row, node)
        || !integration::supported(row, node)
        || !row.context["values"]["results"].is_object()
        || !scheduled::scheduled(row) && !legacy_graph::eligible(tx, row.run, row.attempt).await?
    {
        return Ok(Err("unsupported_rest_intent"));
    }
    let executor=if scheduled::scheduled(row) {scheduled::executor(tx,row).await?}
        else if allowed(tx,row).await? {
            match legacy_graph::executor(row.graph(),node,row.agent) {
                Some(agent) if agent==row.agent => Some(agent),
                Some(agent) if row.snapshot["mcp_rest"].is_null() => {
                    let owner=crate::app::agent::lock_active_manager(tx,row.agent).await?;
                    if owner.is_some() && owner==crate::app::agent::lock_active_manager(tx,agent).await?
                        && row.requester.is_none_or(|user|Some(user)==owner){Some(agent)}else{None}
                }
                _=>None,
            }
        } else {None};
    let prepared = if executor.is_none() {
        Err(rest::Error::Denied)
    } else if scheduled::scheduled(row) && row.snapshot["mcp_dispatch_runtime"]=="rust" {
        let Some(key)=key else{return Ok(Err("rest_admission_unavailable"))};
        let binding=&row.snapshot["mcp_rest_nodes"][&row.node_key];
        let agent=executor.unwrap();
        let authority=crate::app::process::rest_start::agent_grant(tx,row.agent,row.snapshot["mcp_retry_source"].is_string()).await;
        match authority {
            Ok(grant) if grant==row.snapshot["mcp_rest"] && binding["agent"]==agent
                && binding["service"]==service => {
                    match rest::versioned(tx,key,agent,service,&row.receipt["request"]).await {
                        Ok((version,prepared)) if binding["account"]==version=>Ok(prepared),
                        Ok(_)=>Err(rest::Error::Denied),
                        Err(error)=>Err(error),
                    }
                }
            Ok(_)=>Err(rest::Error::Denied),
            Err(error)=>Err(error),
        }
    } else if row.snapshot["mcp_dispatch_runtime"] == "rust" {
        let Some(key) = key else {
            return Ok(Err("rest_admission_unavailable"));
        };
        let mut expected = row.snapshot["mcp_rest"].clone();
        if let Some(accounts) = row.snapshot.get("mcp_rest_accounts") {
            if !expected.is_object() {
                return Ok(Err("invalid_rest_intent"));
            }
            expected["account"] = accounts[service].clone();
        }
        match Box::pin(crate::app::process::rest_start::agent_request(
            tx,
            key,
            row.agent,
            service,
            &row.receipt["request"],
            row.snapshot["mcp_retry_source"].is_string(),
        ))
        .await
        {
            Ok((binding, prepared)) if binding == expected => Ok(prepared),
            Ok(_) => Err(rest::Error::Denied),
            Err(error) => Err(error),
        }
    } else {
        rest::prepare(tx, key, executor.unwrap(), service, &row.receipt["request"]).await
    };
    let request = match prepared {
        Ok(request) => request,
        Err(rest::Error::Storage(error)) => return Err(error),
        Err(rest::Error::Unknown) => return Ok(Err("rest_admission_unavailable")),
        Err(reason) => {
            let rejected = matches!(reason, rest::Error::Rejected);
            sqlx::query(
                "UPDATE public.process_node_attempts SET status='failed',
                receipt=CASE WHEN $2 THEN '{\"status\":\"rejected\"}'::jsonb ELSE receipt END,
                error=$3 WHERE id=$1",
            )
            .bind(row.attempt)
            .bind(rejected)
            .bind(if rejected {
                "REST request rejected before dispatch"
            } else {
                "REST access denied"
            })
            .execute(&mut **tx)
            .await?;
            if scheduled::scheduled(row) {
                scheduled::notify(tx,row.run).await?;
                return Ok(Ok(None));
            }
            if !legacy_graph::finish(tx, row.run, row.attempt, Some("node_failed")).await? {
                return Ok(Err("unsupported_rest_continuation"));
            }
            return Ok(Ok(None));
        }
    };
    // No network access before this transaction commits. Reservation and
    // transition are atomic; a crash after commit is an uncertain outcome.
    let token = Uuid::new_v4().simple().to_string();
    let result=sqlx::query("UPDATE public.process_node_attempts SET status='started',
       receipt=receipt||jsonb_build_object('worker_token',$2::text,'lease_until',clock_timestamp()+interval '360 seconds')
       WHERE id=$1 AND status='rest_ready' AND error IS NULL AND finished_at IS NULL")
       .bind(row.attempt).bind(&token).execute(&mut **tx).await?;
    if result.rows_affected() != 1 {
        return Ok(Err("stale_rest_intent"));
    }
    Ok(Ok(Some(SendOnce {
        run: row.run,
        id: row.attempt,
        token,
        request,
    })))
}

impl SendOnce {
    pub(super) async fn execute(self, pool: &PgPool) -> Result<(), sqlx::Error> {
        let mut send = std::pin::pin!(self.request.send());
        let result=loop {
            tokio::select! {
                biased;
                outcome=&mut send => break outcome.ok().map(|output|json!({"output":output})),
                _=tokio::time::sleep(Duration::from_secs(60)) => {
                    // The lease only detects a lost worker. A slow provider
                    // must not lose its one durable send to a second server.
                    let renewed=sqlx::query("UPDATE public.process_node_attempts a
                         SET receipt=jsonb_set(a.receipt,'{lease_until}',to_jsonb(clock_timestamp()+interval '360 seconds'))
                         FROM public.process_node_runs n, public.process_runs r
                         WHERE n.id=a.node_run_id AND n.run_id=r.id AND r.id=$3 AND r.deleted_at IS NULL
                         AND r.status IN ('running','cancelling') AND r.finished_at IS NULL
                         AND a.id=$1 AND a.status='started' AND a.receipt->>'worker_token'=$2")
                        .bind(self.id).bind(&self.token).bind(self.run).execute(pool).await;
                    match renewed {
                        Ok(receipt) if receipt.rows_affected()==0 => return Ok(()),
                        Ok(_) => (),
                        Err(error)=>tracing::warn!(%error,"Process REST activity renewal failed"),
                    }
                }
            }
        };
        let mut tx = pool.begin().await?;
        // Never replace a terminal run or a newer owner's receipt. A late
        // response during cancellation still settles this exact operation.
        if sqlx::query_scalar::<_,Uuid>("SELECT id FROM public.process_runs WHERE id=$1
            AND status IN ('running','cancelling') AND deleted_at IS NULL AND finished_at IS NULL FOR UPDATE")
            .bind(self.run).fetch_optional(&mut *tx).await?.is_none(){return Ok(())}
        let settled = sqlx::query("UPDATE public.process_node_attempts a SET
            status=CASE WHEN $3::jsonb IS NULL THEN 'started' ELSE 'returned' END,
            receipt=coalesce($3,jsonb_set(a.receipt,'{lease_until}',to_jsonb(clock_timestamp()))),
            error=CASE WHEN $3::jsonb IS NULL THEN 'REST outcome is unknown. Reconcile before retrying.' END
            FROM public.process_node_runs n WHERE a.node_run_id=n.id AND n.run_id=$4
              AND a.id=$1 AND a.status='started' AND a.receipt->>'worker_token'=$2
              AND n.status IN ('waiting','cancelling')")
          .bind(self.id).bind(&self.token).bind(result).bind(self.run).execute(&mut *tx).await?;
        if settled.rows_affected() == 1 {
            super::wake(&mut tx).await?;
            scheduled::notify(&mut tx,self.run).await?;
        }
        tx.commit().await
    }
}
