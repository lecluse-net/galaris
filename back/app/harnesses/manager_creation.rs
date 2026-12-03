//! Wire contract for a receipted, cold Codex directory creation.
//! Neither a directory nor its receipt attests that a runtime is ready.

use reqwest::{Response, StatusCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::status::{ManagerClient, ManagerEndpoint, valid_instance};

const CAPABILITY: &str = "creation-receipt/v1";
const SERVICE: &str = "bridge.harness";
const REPLY_LIMIT: usize = 2_048;

/// The immutable request that the eventual worker must persist before its
/// first submission. Recreate it from that exact tuple when reconciling.
pub struct ColdCreation {
    name: String,
    operation_id: Uuid,
    request_digest: String,
}

#[derive(Serialize)]
struct DigestArguments<'a> {
    name: &'a str,
    template: Option<()>,
}

#[derive(Serialize)]
struct CreateRequest<'a> {
    name: &'a str,
    template: Option<()>,
    operation_id: String,
    request_digest: &'a str,
}

impl ColdCreation {
    /// Create a single safe path segment and the empty template.
    pub fn new(name: &str, operation_id: Uuid) -> Option<Self> {
        if !valid_instance(name) || name.len() > 255 {
            return None;
        }
        let canonical = serde_json::to_vec(&DigestArguments {
            name,
            template: None,
        })
        .ok()?;
        Some(Self {
            name: name.into(),
            operation_id,
            request_digest: format!("{:x}", Sha256::digest(canonical)),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn operation_id(&self) -> Uuid {
        self.operation_id
    }

    pub fn request_digest(&self) -> &str {
        &self.request_digest
    }

    fn body(&self) -> CreateRequest<'_> {
        CreateRequest {
            name: self.name(),
            template: None,
            operation_id: self.operation_id().to_string(),
            request_digest: self.request_digest(),
        }
    }

    fn prove(&self, reply: ReceiptReply) -> Result<CreationReceipt, ReceiptFailure> {
        if reply.instance != self.name()
            || reply.operation_id != self.operation_id().to_string()
            || reply.request_digest != self.request_digest()
            || reply.status != "created"
        {
            return Err(ReceiptFailure::Mismatch);
        }
        Ok(CreationReceipt {
            instance: reply.instance,
            operation_id: self.operation_id(),
            request_digest: reply.request_digest,
        })
    }
}

#[derive(Deserialize)]
struct ManagerIdentity {
    service: String,
    capabilities: Vec<String>,
}

#[derive(Deserialize)]
struct ReceiptReply {
    instance: String,
    status: String,
    operation_id: String,
    request_digest: String,
}

/// Verified creation only. All fields are fixed by the requested operation.
#[derive(Debug, PartialEq, Eq)]
pub struct CreationReceipt {
    instance: String,
    operation_id: Uuid,
    request_digest: String,
}

impl CreationReceipt {
    pub fn instance(&self) -> &str {
        &self.instance
    }

    pub fn operation_id(&self) -> Uuid {
        self.operation_id
    }

    pub fn request_digest(&self) -> &str {
        &self.request_digest
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreflightFailure {
    Unsupported,
    Unreachable,
    Rejected,
    InvalidResponse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptFailure {
    Missing,
    Conflict,
    Mismatch,
    Unreachable,
    Rejected,
    InvalidResponse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreationFailure {
    /// Capability or authentication was not verified. No POST was submitted.
    NotSubmitted(PreflightFailure),
    /// Submission was attempted, but no exact receipt could be established.
    Unconfirmed(ReceiptFailure),
}

impl ManagerClient {
    /// Submit at most once in this invocation. The caller must own a new,
    /// journaled submission, under the exact captured manager coordinates.
    /// After interruption, use only reconcile_codex_creation.
    pub async fn create_codex_once(
        &self,
        manager: &ManagerEndpoint,
        creation: &ColdCreation,
    ) -> Result<CreationReceipt, CreationFailure> {
        self.verify_creation_capability(manager)
            .await
            .map_err(CreationFailure::NotSubmitted)?;
        let token = manager
            .token()
            .ok_or(CreationFailure::NotSubmitted(PreflightFailure::Rejected))?;
        let response = self
            .0
            .post(manager.route(&["instances"]))
            .header("X-Harness-Token", token)
            .json(&creation.body())
            .send()
            .await;
        if let Ok(response) = response
            && response.status() == StatusCode::CREATED
            && let Ok(reply) = read_json(response).await
            && let Ok(receipt) = creation.prove(reply)
        {
            return Ok(receipt);
        }
        // A dropped request, success without the exact proof, or a conflict can
        // all leave an effect. Never resubmit or infer its owner from status.
        self.reconcile_codex_creation(manager, creation)
            .await
            .map_err(CreationFailure::Unconfirmed)
    }

    /// Read the exact receiver receipt only. Missing and conflict are not
    /// authority to send another POST.
    pub async fn reconcile_codex_creation(
        &self,
        manager: &ManagerEndpoint,
        creation: &ColdCreation,
    ) -> Result<CreationReceipt, ReceiptFailure> {
        let mut url = manager.route(&["instances", creation.name(), "creation-receipt"]);
        url.query_pairs_mut()
            .append_pair("operation_id", &creation.operation_id().to_string())
            .append_pair("request_digest", creation.request_digest());
        let token = manager.token().ok_or(ReceiptFailure::Rejected)?;
        let response = self
            .0
            .get(url)
            .header("X-Harness-Token", token)
            .send()
            .await
            .map_err(|_| ReceiptFailure::Unreachable)?;
        match response.status() {
            StatusCode::OK => creation.prove(read_json(response).await?),
            StatusCode::NOT_FOUND => Err(ReceiptFailure::Missing),
            StatusCode::CONFLICT => Err(ReceiptFailure::Conflict),
            _ => Err(ReceiptFailure::Rejected),
        }
    }

    async fn verify_creation_capability(
        &self,
        manager: &ManagerEndpoint,
    ) -> Result<(), PreflightFailure> {
        let token = manager.token().ok_or(PreflightFailure::Rejected)?;
        let response = self
            .0
            .get(manager.route(&[""]))
            .header("X-Harness-Token", token)
            .send()
            .await
            .map_err(|_| PreflightFailure::Unreachable)?;
        if response.status() != StatusCode::OK {
            return Err(PreflightFailure::Rejected);
        }
        let identity: ManagerIdentity = read_json(response).await.map_err(|error| {
            if error == ReceiptFailure::Unreachable {
                PreflightFailure::Unreachable
            } else {
                PreflightFailure::InvalidResponse
            }
        })?;
        if identity.service != SERVICE
            || !identity.capabilities.iter().any(|item| item == CAPABILITY)
        {
            return Err(PreflightFailure::Unsupported);
        }
        Ok(())
    }
}

async fn read_json<T: DeserializeOwned>(mut response: Response) -> Result<T, ReceiptFailure> {
    let mut body = Vec::new();
    while let Some(part) = response
        .chunk()
        .await
        .map_err(|_| ReceiptFailure::Unreachable)?
    {
        if part.len() > REPLY_LIMIT - body.len() {
            return Err(ReceiptFailure::InvalidResponse);
        }
        body.extend_from_slice(&part);
    }
    serde_json::from_slice(&body).map_err(|_| ReceiptFailure::InvalidResponse)
}

#[cfg(test)]
#[path = "manager_creation_tests.rs"]
mod tests;
