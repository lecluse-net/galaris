//! Client for the local executor control plane, not an SSH or HTTP proxy.

use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REPLY: u64 = 1024 * 1024;
const MAX_REQUEST: usize = 60 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ManagerError {
    Unavailable,
    InvalidMessage,
    Rejected,
}

impl ManagerError {
    pub(super) fn detail(&self) -> &'static str {
        match self {
            Self::Unavailable => "Embedded executor manager unavailable",
            Self::InvalidMessage => "Embedded executor manager returned an invalid response",
            Self::Rejected => "The embedded executor rejected the operation",
        }
    }
}

#[derive(Deserialize)]
struct Response {
    id: Option<Uuid>,
    ok: bool,
    result: Option<Map<String, Value>>,
}

pub(super) async fn request(
    operation: &str,
    payload: &Map<String, Value>,
) -> Result<Map<String, Value>, ManagerError> {
    let path = std::env::var_os("GALARIS_EXECUTOR_CONTROL_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/data/ssh-executor/run/control.sock"));
    let id = Uuid::new_v4();
    let mut request =
        serde_json::to_vec(&json!({"id":id, "operation":operation, "payload":payload}))
            .map_err(|_| ManagerError::InvalidMessage)?;
    if request.len() >= MAX_REQUEST {
        return Err(ManagerError::InvalidMessage);
    }
    request.push(b'\n');
    let response = tokio::time::timeout(TIMEOUT, async {
        let mut connection = UnixStream::connect(path)
            .await
            .map_err(|_| ManagerError::Unavailable)?;
        // The daemon needs root to manage the isolated Unix executor users.
        // An executor user cannot impersonate it by replacing a socket.
        if connection
            .peer_cred()
            .map_err(|_| ManagerError::Unavailable)?
            .uid()
            != 0
        {
            return Err(ManagerError::Unavailable);
        }
        connection
            .write_all(&request)
            .await
            .map_err(|_| ManagerError::Unavailable)?;
        let mut buffered = BufReader::new(connection.take(MAX_REPLY));
        let mut response = Vec::new();
        buffered
            .read_until(b'\n', &mut response)
            .await
            .map_err(|_| ManagerError::Unavailable)?;
        if response.last() != Some(&b'\n') {
            return Err(ManagerError::InvalidMessage);
        }
        serde_json::from_slice::<Response>(&response).map_err(|_| ManagerError::InvalidMessage)
    })
    .await
    .map_err(|_| ManagerError::Unavailable)??;
    if !response.ok {
        // Remote error text is not part of the credential-safe public contract.
        return Err(ManagerError::Rejected);
    }
    if response.id != Some(id) {
        return Err(ManagerError::InvalidMessage);
    }
    response.result.ok_or(ManagerError::InvalidMessage)
}
