use crate::app::process::persistence::rest_activities as statements;
use super::*;

pub(super) struct SendOnce {
    run: Uuid,
    id: Uuid,
    token: String,
    request: rest::Prepared,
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
    {
        return Ok(Err("unsupported_rest_intent"));
    }
    let executor = scheduled::executor(tx, row).await?;
    let prepared = if executor.is_none() {
        Err(rest::Error::Denied)
    } else if row.snapshot["mcp_dispatch_runtime"] == "rust" {
        let Some(key) = key else { return Ok(Err("rest_admission_unavailable")); };
        let request = rest::Dispatch {
            launcher: row.agent, executor: executor.unwrap(), target: service,
            input: &row.receipt["request"], snapshot: &row.snapshot,
            node: &row.node_key,
        };
        match rest::DISPATCH.emit((&mut *tx, key, request)).await {
            Ok(Ok(prepared)) => Ok(prepared),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(rest::Error::Unknown),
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
                statements::PREPARE_UPDATE_NODE_ATTEMPTS,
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
            scheduled::notify(tx, row.run).await?;
            return Ok(Ok(None));
        }
    };
    // No network access before this transaction commits. Reservation and
    // transition are atomic; a crash after commit is an uncertain outcome.
    let token = Uuid::new_v4().simple().to_string();
    let result=sqlx::query(statements::PREPARE_UPDATE_NODE_ATTEMPTS_2)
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
        let mut send = std::pin::pin!(self.request);
        let result=loop {
            tokio::select! {
                biased;
                outcome=&mut send => break outcome.ok().map(|output|json!({"output":output})),
                _=tokio::time::sleep(Duration::from_secs(60)) => {
                    // The lease only detects a lost worker. A slow provider
                    // must not lose its one durable send to a second server.
                    let renewed=sqlx::query(statements::EXECUTE_UPDATE_NODE_ATTEMPTS)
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
        if sqlx::query_scalar::<_,Uuid>(statements::EXECUTE_SELECT_RUNS)
            .bind(self.run).fetch_optional(&mut *tx).await?.is_none(){return Ok(())}
        let settled = sqlx::query(statements::EXECUTE_UPDATE_NODE_ATTEMPTS_2)
          .bind(self.id).bind(&self.token).bind(result).bind(self.run).execute(&mut *tx).await?;
        if settled.rows_affected() == 1 {
            super::wake(&mut tx).await?;
            scheduled::notify(&mut tx,self.run).await?;
        }
        tx.commit().await
    }
}
