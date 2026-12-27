//! Only a server-generated proposal can be submitted to the human decision journal.
//! No sender, subject, account id or approval scope comes from the model.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proposal {
    pub(crate) service: i32,
    pub(crate) account: i32,
    code: String,
    email: String,
    pub(crate) receipt: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) delivery: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rendered: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attachment_work: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) delegate: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mutation: Option<(
        crate::app::services::native_capabilities::mail::Change,
        Value,
    )>,
    generation: i32,
    reference: String,
    sender: String,
    subject: String,
    message_id: Option<String>,
    pub(crate) configuration: String,
}

impl Proposal {
    pub(crate) async fn attach(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        approval: Uuid,
    ) -> Result<(), InferenceError> {
        let Some(id) = self.delivery else {
            return Ok(());
        };
        let done=sqlx::query("UPDATE public.mail_outbound_deliveries SET authorization_id=$1,updated_at=now()
            WHERE id=$2 AND authorization_id IS NULL AND status='claimed' AND mcp_recovery_binding=$3")
           .bind(approval).bind(id).bind(&self.configuration).execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
        (done.rows_affected() == 1)
            .then_some(())
            .ok_or(InferenceError::Forbidden)
    }
    pub(crate) fn operation(&self) -> Read {
        self.mutation
            .as_ref()
            .map(|(op, _)| Read::Change(*op))
            .unwrap_or(Read::Process)
    }
    pub(crate) async fn edit(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
    ) -> Result<Plan, InferenceError> {
        let (_, input) = self.mutation.as_ref().ok_or(InferenceError::Forbidden)?;
        let current = Box::pin(Plan::resolve(
            tx,
            key,
            agent,
            self.operation(),
            input,
            DeliveryScope {
                work: self.attachment_work,
                expected: self.delivery,
                observe_missing: false,
            },
        ))
        .await?;
        if current.proposal().as_ref() != Some(self) {
            return Err(InferenceError::Forbidden);
        }
        Ok(current)
    }
    pub(crate) fn selector(&self) -> Value {
        json!({"service_code":self.code,"account_email":self.email})
    }
    pub(crate) fn matches(&self, input: &Value) -> bool {
        if let Some((_, args)) = &self.mutation {
            return args == input;
        }
        input["message_ref"] == self.reference
            && (input["service_code"].is_null() || input["service_code"] == self.code)
            && (input["account_email"].is_null()
                || input["account_email"]
                    .as_str()
                    .is_some_and(|email| email.trim().to_lowercase() == self.email.to_lowercase()))
    }
    pub(crate) fn preview(&self) -> String {
        if let Some((op, args)) = &self.mutation {
            return format!(
                "{} · {} · {} · {}",
                self.code,
                self.email,
                op.tool().name,
                self.rendered.as_ref().unwrap_or(args)
            );
        }
        format!(
            "{} · {} · {} · {}",
            self.code, self.email, self.sender, self.subject
        )
    }
    pub(crate) async fn validate(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
    ) -> Result<(), InferenceError> {
        if self.mutation.is_some() {
            return self.edit(tx, key, agent).await.map(drop);
        }
        let args = json!({"service_code":self.code,"account_email":self.email,"message_ref":self.reference});
        let current = Box::pin(Plan::prepare(tx, key, agent, Read::Process, &args)).await?;
        if current.proposal().as_ref() != Some(self) {
            return Err(InferenceError::Forbidden);
        }
        Ok(())
    }

    pub(crate) async fn apply(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Option<Uuid>,
        approved: bool,
    ) -> Result<Value, InferenceError> {
        self.decide(tx, id, approved, false).await
    }

    /// Persist the Mail side of a common human refusal in the same transaction.
    /// A flag or folder change has no independent delivery or receipt.
    pub(crate) async fn reject(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        approval: Uuid,
    ) -> Result<(), InferenceError> {
        if self.receipt.is_some() {
            self.decide(tx, Some(approval), false, false).await?;
        }
        if let Some(delivery) = self.delivery {
            sqlx::query(
                "UPDATE public.mail_outbound_deliveries
                 SET status='rejected',reviewed_at=now(),updated_at=now(),reviewed_by_user_id=approver_user_id
                 WHERE id=$1 AND authorization_id=$2 AND status='claimed'",
            )
            .bind(delivery)
            .bind(approval)
            .execute(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?;
        }
        Ok(())
    }

    async fn decide(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Option<Uuid>,
        approved: bool,
        known: bool,
    ) -> Result<Value, InferenceError> {
        let receipt = self.receipt.ok_or(InferenceError::Forbidden)?;
        let status: Option<String> = sqlx::query_scalar(
            "UPDATE public.mail_inbound_receipts SET
            authorized_at=CASE WHEN $4 THEN now() END,authorization_id=$3,
            known_contact=known_contact OR $6,
            status=CASE WHEN $4 THEN 'authorized' ELSE 'rejected' END,
            error=CASE WHEN $4 THEN NULL ELSE 'denied' END,updated_at=now()
            WHERE id=$1 AND configuration_fingerprint=$2 AND authorization_generation=$5
                AND status='received' AND authorized_at IS NULL
            RETURNING status",
        )
        .bind(receipt)
        .bind(&self.configuration)
        .bind(id)
        .bind(approved)
        .bind(self.generation)
        .bind(known)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
        Ok(self.result(status.as_deref().ok_or(InferenceError::Forbidden)?))
    }
    fn result(&self, status: &str) -> Value {
        json!({"status":status,"receipt_id":self.receipt,"message_ref":self.reference})
    }
}

impl Plan {
    pub(crate) fn verify_processing(&self, result: &Value) -> Result<(), InferenceError> {
        let grant = self
            .body
            .as_ref()
            .filter(|b| b.receipt.authorized)
            .ok_or(InferenceError::Forbidden)?;
        let proposal = self.proposal().ok_or(InferenceError::Forbidden)?;
        (proposal.result(&grant.receipt.status) == *result)
            .then_some(())
            .ok_or(InferenceError::Forbidden)
    }
    pub(crate) fn proposal(&self) -> Option<Proposal> {
        if let Some(delivery) = &self.delivery {
            let Read::Change(op) = self.operation else {
                return None;
            };
            return Some(Proposal {
                service: self.service,
                account: self.account,
                code: self.code.clone(),
                email: self.email.clone(),
                receipt: None,
                delivery: Some(delivery.id),
                delegate: delivery.delegate,
                attachment_work: delivery.attachment_work,
                rendered: (self.source.is_some() || delivery.attachment_work.is_some())
                    .then(|| delivery.rendered.clone()),
                generation: 0,
                reference: delivery.message_id.clone(),
                sender: self.email.clone(),
                subject: delivery.rendered["subject"].as_str()?.to_owned(),
                message_id: Some(delivery.message_id.clone()),
                configuration: delivery.binding.clone(),
                mutation: Some((op, delivery.args.clone())),
            });
        }
        if let (Read::Change(op), Some((_, args))) = (self.operation, &self.mutation) {
            return Some(Proposal {
                service: self.service,
                account: self.account,
                code: self.code.clone(),
                email: self.email.clone(),
                receipt: None,
                delivery: None,
                delegate: None,
                attachment_work: None,
                rendered: None,
                generation: 0,
                reference: args["message_ref"].as_str()?.to_owned(),
                sender: String::new(),
                subject: String::new(),
                message_id: None,
                configuration: hex::encode(self.configuration),
                mutation: Some((op, args.clone())),
            });
        }
        let body = self.body.as_ref()?;
        let r = &body.receipt;
        Some(Proposal {
            service: self.service,
            account: self.account,
            code: self.code.clone(),
            email: self.email.clone(),
            receipt: Some(r.id),
            delivery: None,
            rendered: None,
            attachment_work: None,
            delegate: None,
            mutation: None,
            generation: r.authorization_generation,
            reference: body.request.reference.clone(),
            sender: r.sender_address.clone(),
            subject: r.subject.clone(),
            message_id: r.message_id.clone(),
            configuration: r.configuration_fingerprint.clone(),
        })
    }

    pub(crate) fn pending(&self) -> bool {
        self.approve_change || self.body.as_ref().is_some_and(|b| b.pending)
    }

    pub(crate) async fn process(
        &self,
        tx: &mut Transaction<'_, Postgres>,
    ) -> Result<Value, InferenceError> {
        let grant = self
            .body
            .as_ref()
            .filter(|b| !b.pending)
            .ok_or(InferenceError::Forbidden)?;
        let proposal = self.proposal().ok_or(InferenceError::Forbidden)?;
        if grant.receipt.authorized {
            return Ok(proposal.result(&grant.receipt.status));
        }
        proposal.decide(tx, None, true, grant.known).await
    }
}
