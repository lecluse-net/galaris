//! Rebind the account on both sides of external I/O. Only committed observations
//! are released to the SDK. No transport is repeated while verifying history.
use super::*;
use crate::{
    app::{
        console::Probe,
        messenger::mail_tools as mail,
        services::native_capabilities::{console::STATUS, search},
    },
    bridge::mail::agent::Plan as MailPlan,
};

pub(super) enum Read {
    Status(Probe),
    Search(search::Plan),
    Mail(Box<MailPlan>, bool),
}

pub(super) enum Proof {
    Status([u8; 32]),
    Search(search::Plan),
    Mail(Box<MailPlan>),
}

impl DeepTools {
    pub(super) async fn remote_read(
        &self,
        tx: &mut Tx<'_>,
        entry: &Definition,
        call: &EffectCall,
    ) -> Result<Option<Read>, InferenceError> {
        let binding = &entry.binding;
        if binding.requires_approval() {
            return Ok(None);
        }
        let read = if call.tool_name == STATUS.name {
            Read::Status(
                Box::pin(native::console_probe(
                    tx,
                    &self.context,
                    binding,
                    call,
                    &self.key,
                ))
                .await?,
            )
        } else if native::search::direct(binding) {
            Read::Search(Box::pin(native::search::prepare(tx, &self.context, binding, call)).await?)
        } else if native::is_mail_read(&call.tool_name) {
            let plan = Box::pin(native::mail_plan(
                tx,
                &self.context,
                binding,
                call,
                &self.key,
            ))
            .await?;
            Read::Mail(
                Box::new(plan),
                call.tool_name == mail::Read::Status.tool().name,
            )
        } else {
            return Ok(None);
        };
        Ok(Some(read))
    }
}

impl Read {
    pub(super) async fn execute(self) -> Result<(Proof, Value), InferenceError> {
        match self {
            Self::Status(probe) => Ok((Proof::Status(probe.binding), probe.inspect().await)),
            Self::Search(plan) => {
                let value = plan.execute().await;
                Ok((Proof::Search(plan), value))
            }
            Self::Mail(plan, _) => {
                let value = if plan.pending() {
                    json!(native::REQUIRES_PROCESSING)
                } else {
                    plan.execute()
                        .await
                        .ok_or(InferenceError::Unavailable("Mail provider unavailable."))?
                };
                Ok((Proof::Mail(plan), value))
            }
        }
    }

    pub(super) async fn finish(
        self,
        tx: &mut Tx<'_>,
        proof: Proof,
        value: Value,
    ) -> Result<(Value, bool), InferenceError> {
        match (self, proof) {
            (Self::Status(probe), Proof::Status(binding)) if probe.binding == binding => (),
            (Self::Search(plan), Proof::Search(previous)) if plan == previous => (),
            (Self::Mail(plan, _), Proof::Mail(previous)) if plan == previous => {
                if plan.pending() {
                    return Ok((value, true));
                }
                plan.record(tx, &value).await.map_err(|_| STORAGE)?;
            }
            _ => return Err(DENIED),
        }
        Ok((value, false))
    }
}
