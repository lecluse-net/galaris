//! Loopback IMAP fixture. The committed key is synthetic, never trusted by production.

use super::*;
use rustls::{
    ServerConfig, ServerConnection,
    pki_types::{CertificateDer, PrivateKeyDer, UnixTime},
    time_provider::TimeProvider,
};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};

#[derive(Debug)]
struct FixtureClock;

impl TimeProvider for FixtureClock {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(Duration::from_secs(
            1_800_000_000,
        )))
    }
}

fn certificate() -> CertificateDer<'static> {
    CertificateDer::from(include_bytes!("fixtures/synthetic-cert.der").as_slice())
}

pub(in crate::bridge::mail) fn trust() -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(certificate()).unwrap();
    Arc::new(
        ClientConfig::builder_with_details(
            Arc::new(rustls::crypto::ring::default_provider()),
            Arc::new(FixtureClock),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth(),
    )
}

pub(in crate::bridge::mail) fn settings(port: u16, security: Security) -> Settings {
    Settings {
        host: "127.0.0.1".into(),
        port,
        security,
        username: "fixture@example.test".into(),
        password: "synthetic secret".into(),
        connect_timeout: Duration::from_secs(2),
        operation_timeout: Duration::from_secs(3),
    }
}

pub(in crate::bridge::mail) async fn serve(security: Security) -> (u16, JoinHandle<()>) {
    serve_with_gate(security, None).await
}

pub(in crate::bridge::mail) async fn serve_paused() -> (
    u16,
    JoinHandle<()>,
    oneshot::Receiver<()>,
    oneshot::Sender<()>,
) {
    let (observed, on_list) = oneshot::channel();
    let (resume, permit) = oneshot::channel();
    let (port, worker) = serve_with_gate(Security::Tls, Some((observed, permit))).await;
    (port, worker, on_list, resume)
}

async fn serve_with_gate(
    security: Security,
    gate: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let worker = tokio::spawn(async move {
        let (socket, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let socket = socket.into_std().unwrap();
        tokio::task::spawn_blocking(move || {
            socket.set_nonblocking(false).unwrap();
            let socket = DeadlineIo { socket, deadline: Instant::now() + Duration::from_secs(5) };
            let socket = if security == Security::StartTls {
                let mut wire = BufReader::new(socket);
                reply(&mut wire, b"* OK fixture\r\n");
                expect(&mut wire, b"A0 STARTTLS");
                reply(&mut wire, b"A0 OK negotiate TLS\r\n");
                assert!(wire.buffer().is_empty(), "the client must not send credentials before TLS");
                wire.into_inner()
            } else {
                socket
            };
            let keys = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions().unwrap().with_no_client_auth()
                .with_single_cert(vec![certificate()], PrivateKeyDer::try_from(
                    include_bytes!("fixtures/synthetic-key.der").as_slice(),
                ).unwrap()).unwrap();
            let mut wire = BufReader::new(StreamOwned::new(ServerConnection::new(Arc::new(keys)).unwrap(), socket));
            if security == Security::Tls {
                reply(&mut wire, b"* OK fixture\r\n");
            }
            expect(&mut wire, b"A1 LOGIN \"fixture@example.test\" \"synthetic secret\"");
            reply(&mut wire, b"A1 OK accepted\r\n");
            expect(&mut wire, b"A2 NOOP");
            reply(&mut wire, b"A2 OK\r\n");
            expect(&mut wire, b"A3 LIST \"\" *");
            if let Some((observed, permit)) = gate {
                observed.send(()).unwrap();
                permit.blocking_recv().unwrap();
            }
            reply(&mut wire, b"* LIST (\\HasNoChildren) \"/\" INBOX\r\n* LIST (\\Sent) NIL \"Envoy&AOk-s\"\r\n* LIST (\\NoSelect) \".\" {11}\r\nOther box/x\r\nA3 OK listed\r\n");
            expect(&mut wire, b"A4 LOGOUT");
        }).await.unwrap();
    });
    (port, worker)
}

fn reply<S: Read + Write>(wire: &mut BufReader<S>, bytes: &[u8]) {
    wire.get_mut().write_all(bytes).unwrap();
    wire.get_mut().flush().unwrap();
}

fn expect<S: Read + Write>(wire: &mut BufReader<S>, expected: &[u8]) {
    // No transcript goes to a panic/log, including when a login mismatches.
    let mut budget = MAX_LINE;
    assert!(
        read_line(wire, &mut budget).unwrap() == expected,
        "unexpected IMAP command"
    );
}
