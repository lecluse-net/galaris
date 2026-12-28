//! Chat Work effects commit with their sealed turn, outside Work-only approval.
use super::*;
use crate::app::work::progress::amendment;

const MODEL_UNAVAILABLE: &str =
    "Work was not created. No usable model is configured for the requested Work route.";

impl Binding {
    pub(crate) fn is_submission(
        &self,
        agent: i32,
        round: Uuid,
        service: i32,
        connection: i32,
        digest: [u8; 32],
    ) -> bool {
        self.name == caps::WORK_RUN.name
            && !self.ask
            && self.skill.is_none()
            && self.agent == agent
            && self.run == round
            && self.service == Some(service)
            && self.connection == Some(connection)
            && self.context_hash == Some(digest)
    }
}

pub(crate) async fn invoke_submission(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    key: &Encryption,
    reads: &[ToolReceipt],
) -> Result<Outcome, InferenceError> {
    let Context::Conversation { claim, requester, .. } = context else {
        return Err(InferenceError::Forbidden);
    };
    let (_, Permit::WorkRun(input)) = admit(tx, context, binding, call).await? else {
        return Err(InferenceError::Forbidden);
    };
    let connection = binding.connection.ok_or(InferenceError::Forbidden)?;
    let mut transaction = tx.begin().await.map_err(|_| InferenceError::Storage)?;
    let response = if amendment::requested(call) {
        amendment::Actor {
            agent: claim.agent_id,
            user: *requester,
            room: input.room,
            connection,
            round: claim.round_id,
        }
        .apply(&mut transaction, call, reads)
        .await
    } else {
        submit::submit(
            &mut transaction,
            claim,
            *requester,
            connection,
            input,
            call,
            key,
            reads,
        )
        .await
    };
    match response {
        Ok(value) => {
            context.lock(&mut transaction).await?;
            transaction
                .commit()
                .await
                .map_err(|_| InferenceError::Storage)?;
            Ok(Outcome::Completed(value))
        }
        Err(error @ (InferenceError::InvalidRequest(_) | InferenceError::ModelNotFound
            | InferenceError::MissingModel(_))) => {
            transaction
                .rollback()
                .await
                .map_err(|_| InferenceError::Storage)?;
            let reason = match error {
                InferenceError::InvalidRequest(_) => INVALID_TOOL_ARGUMENTS.to_owned(),
                InferenceError::MissingModel(_) => format!("Work was not created. {error}"),
                _ => MODEL_UNAVAILABLE.to_owned(),
            };
            Ok(Outcome::Rejected(Value::String(reason)))
        }
        Err(error) => Err(error),
    }
}

pub(super) async fn verify(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    result: &Value,
) -> Result<(), InferenceError> {
    let Context::Conversation { claim, requester, .. } = context else {
        return Err(InferenceError::Forbidden);
    };
    let (_, Permit::WorkRun(input)) = admit(tx, context, binding, call).await? else {
        return Err(InferenceError::Forbidden);
    };
    if matches!(result.as_str(), Some(INVALID_TOOL_ARGUMENTS | MODEL_UNAVAILABLE)) {
        return Ok(());
    }
    if amendment::requested(call) {
        return amendment::Actor {
            agent: claim.agent_id,
            user: *requester,
            room: input.room,
            connection: binding.connection.ok_or(InferenceError::Forbidden)?,
            round: claim.round_id,
        }
        .verify(tx, call, result)
        .await;
    }
    submit::verify(
        tx,
        claim,
        *requester,
        binding.connection.ok_or(InferenceError::Forbidden)?,
        &input,
        call,
        result,
    )
    .await
}
