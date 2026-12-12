use super::*;
use crate::app::image::pdf::{self, Authority, Context, Receipt, Request};

struct Approved<'a> {
    claim: &'a Claim,
    key: &'a Encryption,
}

impl Authority for Approved<'_> {
    async fn revalidate(
        &self,
        db: &mut Tx<'_>,
        _: Context<'_>,
        _: Request<'_>,
    ) -> Result<bool, sqlx::Error> {
        Ok(Box::pin(self.claim.recheck(db, self.key)).await.is_ok())
    }
    async fn record(&self, db: &mut Tx<'_>, receipt: &Receipt) -> Result<(), pdf::Error> {
        let proposal = &self.claim.proposal;
        let DirectoryApprovalInput::Service(change) = &proposal.arguments else {
            return Err(pdf::Error::Denied);
        };
        let current = Box::pin(change.snapshot(db, proposal.agent_id, proposal.scope, self.key))
            .await
            .map_err(|_| pdf::Error::Denied)?;
        let value = serde_json::to_value(receipt).map_err(|_| pdf::Error::Unavailable)?;
        self.claim
            .record_in(db, self.key, &value, &current)
            .await
            .map_err(|_| pdf::Error::Denied)
    }
}
impl Claim {
    pub(super) async fn pdf_page(
        &self,
        pool: &PgPool,
        key: &Encryption,
        shutdown: CancellationToken,
    ) -> Result<Value, InferenceError> {
        let DirectoryApprovalInput::Service(change) = &self.proposal.arguments else {
            return Err(DENY);
        };
        let request = pdf::approval::request(&change.args)?;
        let root = crate::core::storage::configured_file_root().ok_or(DENY)?;
        let context = Context {
            agent_id: self.proposal.agent_id,
            runtime: "internal",
            work_id: change.work,
        };
        let receipt = Box::pin(pdf::convert_owned_pdf(
            pool,
            &root,
            &Approved { claim: self, key },
            context,
            request,
            &shutdown,
        ))
        .await
        .map_err(|_| DENY)?;
        serde_json::to_value(receipt).map_err(|_| InferenceError::Storage)
    }
}
