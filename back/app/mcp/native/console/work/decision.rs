//! A remembered choice can change the catalogue during an SDK callback.
//! Bind the observed transition to the same sealed Work receipt as the
//! original decision. A change to any other tool or to the budget fails closed.
use super::*;
use crate::app::services::team_directory::{self, PolicyMode, PolicySource, approval};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CatalogueChange {
    original: Grant,
    current: Grant,
}

impl Grant {
    pub(super) fn check_catalogue(
        self,
        observed: Grant,
        receipts: &[ToolReceipt],
    ) -> Result<(), InferenceError> {
        let expected = match receipts.iter().rev().find(|r| r.catalogue_change.is_some()) {
            Some(receipt) => {
                let change = receipt.catalogue_change.ok_or(DENIED)?;
                if receipt.approval.is_none() || change.original != self {
                    return Err(DENIED);
                }
                change.current
            }
            None => self,
        };
        (expected == observed).then_some(()).ok_or(DENIED)
    }

    pub(super) async fn after_decision(
        self,
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
        before: &[Definition],
        held: &WaitingTool,
    ) -> Result<(Grant, Option<CatalogueChange>), InferenceError> {
        let (current, entries) = Self::resolve(tx, context, key).await?;
        if current.limit != self.limit {
            return Err(DENIED);
        }
        if entries == before {
            return Ok((current, None));
        }
        let name = &held.call.tool_name;
        if !before
            .iter()
            .filter(|d| d.name != *name)
            .eq(entries.iter().filter(|d| d.name != *name))
        {
            return Err(DENIED);
        }
        let proposal = work_proposal(&held.claim, held.requester, &held.binding, &held.call)?;
        let allowed = approval::remembered_work_choice(tx, key, &proposal, held.request_id)
            .await?
            .ok_or(DENIED)?;
        let (scope, mode, source) = team_directory::proposal_policy(tx, &proposal).await?;
        if scope != proposal.scope || source != PolicySource::Connection {
            return Err(DENIED);
        }
        match (allowed, mode, entries.iter().find(|d| d.name == *name)) {
            (false, PolicyMode::Disabled, None) => (),
            (true, PolicyMode::Enabled, Some(entry))
                if entry.binding.agent == held.claim.agent_id
                    && entry.binding.run == held.claim.run_id
                    && entry.binding.service == Some(scope.service_id)
                    && entry.binding.connection == Some(scope.connection_id) =>
            {
                ()
            }
            _ => return Err(DENIED),
        }
        Ok((
            current,
            Some(CatalogueChange {
                original: self,
                current,
            }),
        ))
    }
}
