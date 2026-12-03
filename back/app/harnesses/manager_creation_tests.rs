use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use fernet::Fernet;
use serde_json::{Value, json};

use super::*;
use crate::status::manager_client;

const NAME: &str = "synthetic-codex";
const OPERATION: &str = "ae217c65-df09-4ca9-b207-4d66252cbfde";
const OTHER: &str = "045a13c6-886c-45cb-9587-8863b68988e1";
const DIGEST: &str = "2fe7641cfc5cdbe447ee1f56acfdb456c0650f2471ae3e485a295773725f2d3f";

enum Reply {
    Json(&'static str, Value),
    DropAck,
}

fn capability(supported: bool) -> Reply {
    let options = if supported {
        vec!["compose-lifecycle", "file-share", "creation-receipt/v1"]
    } else {
        vec!["compose-lifecycle", "file-share"]
    };
    Reply::Json(
        "200 OK",
        json!({
            "status": "online", "service": "bridge.harness", "version": "1.1.0", "capabilities": options,
        }),
    )
}

fn receipt(code: &'static str, operation: &str) -> Reply {
    Reply::Json(
        code,
        json!({
            "instance": NAME, "status": "created", "operation_id": operation, "request_digest": DIGEST,
        }),
    )
}

struct Received {
    line: String,
    body: Vec<u8>,
    token: String,
}

impl Received {
    fn read(socket: &mut TcpStream, signer: &Fernet) -> Self {
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        let mut length = 0;
        let mut token = None;
        loop {
            let mut field = String::new();
            assert!(reader.read_line(&mut field).unwrap() > 0);
            if field == "\r\n" {
                break;
            }
            if let Some((name, value)) = field.split_once(':') {
                match name.to_ascii_lowercase().as_str() {
                    "content-length" => length = value.trim().parse::<usize>().unwrap(),
                    "x-harness-token" => token = Some(value.trim().to_owned()),
                    "authorization" => panic!("a manager request forwarded a bearer"),
                    _ => {}
                }
            }
        }
        assert!(length <= 4_096);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let token = token.expect("manager authentication is required");
        assert_eq!(signer.decrypt_with_ttl(&token, 60).unwrap(), b"auth");
        Self {
            line: line.trim_end().into(),
            body,
            token,
        }
    }
}

struct FakeManager {
    endpoint: ManagerEndpoint,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Vec<Received>>>,
}

impl FakeManager {
    fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let key = Fernet::generate_key();
        let endpoint = ManagerEndpoint::from_settings(
            &format!("http://{}/managed/", server.local_addr().unwrap()),
            &key,
        )
        .unwrap();
        let signer = Fernet::new(&key).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let mut replies: VecDeque<_> = replies.into_iter().collect();
        let worker = thread::spawn(move || {
            let mut seen = Vec::new();
            loop {
                let mut socket = match server.accept() {
                    Ok((socket, _)) => socket,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        if stopping.load(Ordering::Acquire) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("manager fixture accept failed: {error}"),
                };
                seen.push(Received::read(&mut socket, &signer));
                match replies.pop_front().expect("unexpected manager request") {
                    Reply::DropAck => {} // Close after fully receiving the original POST.
                    Reply::Json(code, value) => {
                        let body = serde_json::to_string(&value).unwrap();
                        write!(
                            socket,
                            "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len(),
                        )
                        .unwrap();
                    }
                }
            }
            assert!(
                replies.is_empty(),
                "the expected manager requests did not arrive"
            );
            seen
        });
        Self {
            endpoint,
            stop,
            worker: Some(worker),
        }
    }

    fn finish(mut self) -> Vec<Received> {
        self.stop.store(true, Ordering::Release);
        self.worker.take().unwrap().join().unwrap()
    }
}

impl Drop for FakeManager {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn cold_creation() -> ColdCreation {
    let operation = Uuid::parse_str(OPERATION).unwrap();
    let creation = ColdCreation::new(NAME, operation).unwrap();
    assert_eq!(creation.request_digest(), DIGEST);
    creation
}

fn create(manager: &FakeManager) -> Result<CreationReceipt, CreationFailure> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            manager_client()
                .unwrap()
                .create_codex_once(&manager.endpoint, &cold_creation())
                .await
        })
}

fn assert_trace(seen: &[Received], read_receipt: bool) {
    assert_eq!(seen.len(), if read_receipt { 3 } else { 2 });
    assert_eq!(seen[0].line, "GET /managed/ HTTP/1.1");
    assert_eq!(seen[1].line, "POST /managed/instances HTTP/1.1");
    assert!(seen[0].body.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&seen[1].body).unwrap(),
        json!({"name": NAME, "template": null, "operation_id": OPERATION, "request_digest": DIGEST})
    );
    assert_ne!(seen[0].token, seen[1].token);
    if read_receipt {
        assert_eq!(
            seen[2].line,
            format!(
                "GET /managed/instances/{NAME}/creation-receipt?operation_id={OPERATION}&request_digest={DIGEST} HTTP/1.1"
            )
        );
        assert!(seen[2].body.is_empty());
        assert_ne!(seen[2].token, seen[1].token);
    }
}

#[test]
fn legacy_manager_is_never_sent_a_create() {
    let manager = FakeManager::new([capability(false)]);
    let result = create(&manager);
    let seen = manager.finish();
    assert_eq!(
        result,
        Err(CreationFailure::NotSubmitted(PreflightFailure::Unsupported))
    );
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].line, "GET /managed/ HTTP/1.1");
}

#[test]
fn rejected_preflight_does_not_submit_anything() {
    let manager = FakeManager::new([Reply::Json("403 Forbidden", json!({"detail":"synthetic"}))]);
    let result = create(&manager);
    let seen = manager.finish();
    assert_eq!(
        result,
        Err(CreationFailure::NotSubmitted(PreflightFailure::Rejected))
    );
    assert_eq!(seen.len(), 1);
}

#[test]
fn successful_post_requires_the_exact_receipt() {
    let manager = FakeManager::new([capability(true), receipt("201 Created", OPERATION)]);
    let result = create(&manager).unwrap();
    let seen = manager.finish();
    assert_eq!(result.instance(), NAME);
    assert_eq!(result.operation_id(), Uuid::parse_str(OPERATION).unwrap());
    assert_eq!(result.request_digest(), DIGEST);
    assert_trace(&seen, false);
}

#[test]
fn lost_ack_is_reconciled_without_another_post() {
    let manager = FakeManager::new([
        capability(true),
        Reply::DropAck,
        receipt("200 OK", OPERATION),
    ]);
    let result = create(&manager).unwrap();
    assert_eq!(result.operation_id(), Uuid::parse_str(OPERATION).unwrap());
    assert_trace(&manager.finish(), true);
}

#[test]
fn mismatched_ack_and_receipt_are_not_attributed() {
    let manager = FakeManager::new([
        capability(true),
        receipt("201 Created", OTHER),
        receipt("200 OK", OTHER),
    ]);
    let result = create(&manager);
    let seen = manager.finish();
    assert_eq!(
        result,
        Err(CreationFailure::Unconfirmed(ReceiptFailure::Mismatch))
    );
    assert_trace(&seen, true);
}

#[test]
fn absent_or_conflicting_receipt_is_not_authority_to_post_again() {
    for (code, failure) in [
        ("404 Not Found", ReceiptFailure::Missing),
        ("409 Conflict", ReceiptFailure::Conflict),
    ] {
        let manager = FakeManager::new([
            capability(true),
            Reply::DropAck,
            Reply::Json(code, json!({"detail":"synthetic"})),
        ]);
        let result = create(&manager);
        let seen = manager.finish();
        assert_eq!(result, Err(CreationFailure::Unconfirmed(failure)));
        assert_trace(&seen, true);
    }
}

#[test]
fn recovered_operation_reads_only_the_receipt() {
    let manager = FakeManager::new([receipt("200 OK", OPERATION)]);
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            manager_client()
                .unwrap()
                .reconcile_codex_creation(&manager.endpoint, &cold_creation())
                .await
        })
        .unwrap();
    assert_eq!(result.request_digest(), DIGEST);
    let seen = manager.finish();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].line,
        format!(
            "GET /managed/instances/{NAME}/creation-receipt?operation_id={OPERATION}&request_digest={DIGEST} HTTP/1.1"
        )
    );
}
