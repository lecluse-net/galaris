//! Connect the durable PLAN state machine to qualified tool-free provider transports.

use std::time::Duration;

use galaris_conversation::ConversationAuthorization;
use galaris_database::{Connection, Error, PgConnection, Postgres, Settings, Transaction};
use galaris_llm::standalone_responses::{self as provider, Completed, Model, PlanStage, State, Submission};
use galaris_params::ParameterEncryption;
use galaris_services::private_file_create_authorization as approvals;
use galaris_task::{standalone_execution::RequesterPolicy, standalone_plan::{self as plan, Action, Authority, Flight, Kind, Wire}};

struct Responses;

impl Wire for Responses {
    type InventoryClaim = approvals::Claim;

    fn supports(model: &Model) -> bool {
        provider::supports_plain_plan(model)
    }

    fn supports_flat(model: &Model) -> bool {
        provider::supports_flat_plan(model)
    }

    fn supports_recovery(model: &Model) -> bool {
        provider::supports_flat_plan(model)
    }

    fn supports_explicit_inventory(model: &Model) -> bool {
        provider::supports_flat_plan(model)
    }

    async fn task_get_account(
        tx: &mut Transaction<'_, Postgres>, agent: i32, requester: i32,
    ) -> Result<Option<(i32, i32)>, Error> {
        if !galaris_authorize::role_privileges::lock_effective_privilege(tx, requester, None, "TASK_ACCESS").await? {
            return Ok(None);
        }
        Ok(galaris_services::function_policy::lock_native_task_get(tx, agent).await?
            .map(|account| (account.service, account.connection)))
    }

    async fn inventory_connection(
        tx: &mut Transaction<'_, Postgres>, agent: i32,
    ) -> Result<Option<plan::InventoryAccount>, Error> {
        Ok(galaris_connection::inventory_creation::binding(tx, agent)
            .await?
            .map(|(service, connection, ask)| plan::InventoryAccount { service, connection, ask }))
    }

    async fn inventory_authorization(
        tx: &mut Transaction<'_, Postgres>, encryption: &ParameterEncryption,
        request: plan::InventoryRequest<'_>,
    ) -> Result<plan::InventoryAdmission<Self::InventoryClaim>, Error> {
        use plan::InventoryAdmission as State;
        let master = std::env::var("ENCRYPTION_MASTER_KEY")
            .map_err(|_| Error::Protocol("Missing PLAN authorization signing configuration".into()))?;
        let key = approvals::FingerprintKey::from_master(&master)
            .ok_or_else(|| Error::Protocol("Invalid PLAN authorization signing configuration".into()))?;
        let state = approvals::begin(tx, encryption, &key, approvals::FileCreate {
            service: request.account.service,
            connection: request.account.connection,
            agent: request.agent,
            task: request.task,
            operation: request.operation,
            name: request.name,
            content: request.content,
            context_snapshot: request.context_snapshot,
            expected_request: request.expected_request,
        }).await?;
        Ok(match state {
            approvals::Admission::Pending(id) => State::Pending(id),
            approvals::Admission::Permit(claim) => State::Permit(claim),
            approvals::Admission::Completed(receipt) => State::Completed(receipt.uri),
            approvals::Admission::Closed(_) => State::Closed,
            approvals::Admission::Busy => State::Busy,
        })
    }

    async fn inventory_review(
        tx: &mut Transaction<'_, Postgres>, request: &str, agent: i32, task: &str,
    ) -> Result<plan::InventoryObservation, Error> {
        use plan::InventoryObservation as State;
        Ok(match approvals::status(tx, request, agent, task).await? {
            approvals::Observation::Pending => State::Pending,
            approvals::Observation::Approved => State::Approved,
            approvals::Observation::Closed(_) => State::Closed,
        })
    }

    async fn finish_inventory(
        tx: &mut Transaction<'_, Postgres>, encryption: &ParameterEncryption,
        claim: Self::InventoryClaim, uri: String, size: usize,
    ) -> Result<(), Error> {
        approvals::finish(tx, encryption, claim, &approvals::Receipt::created(uri, size)).await
    }

    async fn reserve(
        tx: &mut Transaction<'_, Postgres>, flight: &Flight, model: Model, key: String,
        prompt: String, instructions: String, deadline: Duration,
    ) -> Result<Result<Submission, String>, Error> {
        match flight.kind() {
            Kind::Planner => provider::reserve_plan_stage::<Authority<1>, ConversationAuthorization>(
                tx, &flight.slot(), model, key, prompt, instructions, deadline, PlanStage::Planner,
            ).await,
            Kind::Recovery => provider::reserve_plan_stage::<Authority<4>, ConversationAuthorization>(
                tx, &flight.slot(), model, key, prompt, instructions, deadline, PlanStage::Recovery,
            ).await,
            Kind::Leaf => provider::reserve_plan_stage::<Authority<2>, ConversationAuthorization>(
                tx, &flight.slot(), model, key, prompt, instructions, deadline, PlanStage::Leaf,
            ).await,
            Kind::Summary => provider::reserve_plan_stage::<Authority<3>, ConversationAuthorization>(
                tx, &flight.slot(), model, key, prompt, instructions, deadline, PlanStage::Summary,
            ).await,
        }
    }

    async fn receipt(tx: &mut Transaction<'_, Postgres>, flight: &Flight) -> Result<State, Error> {
        let stage = match flight.kind() {
            Kind::Planner => PlanStage::Planner,
            Kind::Recovery => PlanStage::Recovery,
            Kind::Leaf => PlanStage::Leaf,
            Kind::Summary => PlanStage::Summary,
        };
        provider::plan_stage_receipt(tx, &flight.slot(), flight.model(), stage).await
    }
}

async fn authority_ended(pg: &mut PgConnection, settings: &Settings, flight: &Flight) {
    let mut delay = Duration::from_millis(100);
    loop {
        let state = async {
            let mut tx = pg.begin().await?;
            let current = plan::flight_current(&mut tx, flight).await?;
            tx.commit().await?;
            Ok::<_, Error>(current)
        }.await;
        match state {
            Ok(false) => return,
            Ok(true) => delay = Duration::from_millis(100),
            Err(error) => {
                eprintln!("Standalone PLAN authority observation failed: {}", settings.diagnostic(&error));
                delay = (delay * 2).min(Duration::from_secs(2));
            }
        }
        tokio::time::sleep(delay).await;
    }
}

/// One scheduler visit submits at most one call. A committed result is used
/// once under the same lease or later under the recovered attempt, not resent.
pub async fn execute<P: RequesterPolicy>(
    settings: &Settings, encryption: &ParameterEncryption, root: &str,
) -> Result<bool, String> {
    let diagnostic = |error| settings.diagnostic(&error);
    let mut pg = settings.connect_for_write("galaris-standalone-plan").await?;
    let mut last = None;
    for _ in 0..2 {
        let mut tx = pg.begin().await.map_err(diagnostic)?;
        let next = plan::advance::<P, Responses>(&mut tx, encryption, root, last.as_ref())
            .await.map_err(diagnostic)?;
        if matches!(next, Action::Send(..)) && last.is_some() {
            return Err("Standalone PLAN tried to reserve an extra slot during settlement".into());
        }
        // An external request never starts before the reservation is durable.
        tx.commit().await.map_err(diagnostic)?;
        let (flight, result) = match next {
            Action::NotOwned | Action::Idle => return Ok(last.is_some()),
            Action::Progress => return Ok(true),
            Action::Send(flight, submission) => {
                let result = tokio::select! {
                    biased;
                    result = submission.send() => result,
                    () = authority_ended(&mut pg, settings, &flight) => Completed::revoked_plan_transport_stop(),
                };
                (flight, result)
            }
            Action::Ambiguous(flight) => (flight, Completed::ambiguous()),
        };
        let mut tx = pg.begin().await.map_err(diagnostic)?;
        result.record::<super::FailureWriter>(&mut tx, settings, flight.run().to_owned()).await?;
        tx.commit().await.map_err(diagnostic)?;
        last = Some(flight);
    }
    Ok(last.is_some())
}
