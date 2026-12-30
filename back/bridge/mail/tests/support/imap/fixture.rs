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
    CertificateDer::from(include_bytes!("../../../../../core/tls/tests/unit/fixtures/synthetic-cert.der").as_slice())
}

pub(in crate::bridge::mail) fn trust() -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(certificate()).unwrap();
    Arc::new(
        ClientConfig::builder_with_details(
            Arc::new(crate::core::tls::provider()),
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
    serve_with_gate(security, None, false, false, false, false).await
}

pub(crate) async fn serve_indexed() -> (u16, JoinHandle<()>) {
    serve_with_gate(Security::Tls, None, true, false, false, false).await
}

pub(in crate::bridge::mail) async fn serve_header() -> (u16, JoinHandle<()>) {
    serve_with_gate(Security::Tls, None, false, true, false, false).await
}

pub(in crate::bridge::mail) async fn serve_browser() -> (u16, JoinHandle<()>) {
    serve_with_gate(Security::Tls, None, false, true, true, false).await
}

pub(crate) async fn serve_paused() -> (
    u16,
    JoinHandle<()>,
    oneshot::Receiver<()>,
    oneshot::Sender<()>,
) {
    serve_mail(false, false).await
}

pub(crate) async fn serve_mail(
    search: bool,
    read: bool,
) -> (
    u16,
    JoinHandle<()>,
    oneshot::Receiver<()>,
    oneshot::Sender<()>,
) {
    let (observed, on_list) = oneshot::channel();
    let (resume, permit) = oneshot::channel();
    let (port, worker) = serve_with_gate(
        Security::Tls,
        Some((observed, permit)),
        false,
        search,
        read,
        false,
    )
    .await;
    (port, worker, on_list, resume)
}

pub(crate) async fn serve_reply() -> (
    u16,
    JoinHandle<()>,
    oneshot::Receiver<()>,
    oneshot::Sender<()>,
) {
    let (observed, on_list) = oneshot::channel();
    let (resume, permit) = oneshot::channel();
    let (port, server) = serve_scenario(
        Security::Tls,
        Some((observed, permit)),
        false,
        true,
        true,
        0,
        None,
        Some(FolderAction::MissingReceipt),
    )
    .await;
    (port, server, on_list, resume)
}

async fn serve_with_gate(
    security: Security,
    gate: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    indexed: bool,
    search: bool,
    read: bool,
    edits: bool,
) -> (u16, JoinHandle<()>) {
    serve_scenario(
        security,
        gate,
        indexed,
        search,
        read,
        if edits { 3 } else { 0 },
        None,
        None,
    )
    .await
}

pub(crate) async fn serve_archive() -> (u16, JoinHandle<()>, oneshot::Receiver<Vec<u8>>) {
    let (writer, mime) = oneshot::channel();
    let (port, worker) =
        serve_scenario(Security::Tls, None, false, false, false, 0, Some(writer), None).await;
    (port, worker, mime)
}

pub(in crate::bridge::mail) async fn serve_folder(command: &'static [u8], accepted: bool) -> (u16, JoinHandle<()>) {
    serve_scenario(Security::Tls, None, false, false, false, 2, None, Some(FolderAction::Edit(command, accepted))).await
}

#[derive(Clone, Copy)]
enum FolderAction {
    MissingReceipt,
    Page,
    Idle,
    Edit(&'static [u8], bool),
    Empty(bool),
}

pub(in crate::bridge::mail) async fn serve_pages() -> (u16, JoinHandle<()>) {
    serve_scenario(Security::Tls, None, false, false, false, 5, None, Some(FolderAction::Page)).await
}

pub(super) async fn serve_idle() -> (u16, JoinHandle<()>) {
    serve_scenario(Security::StartTls, None, false, false, false, 1, None, Some(FolderAction::Idle)).await
}

fn page_round<S: Read + Write>(wire: &mut BufReader<S>, round: usize) {
    let first = read_line(wire).unwrap();
    if round >= 3 && first == b"I1 CAPABILITY" {
        reply(wire, b"* CAPABILITY IMAP4rev1\r\nI1 OK\r\n");
        expect(wire, b"A4 LOGOUT");
        return;
    }
    assert_eq!(first, b"A3 LIST \"\" *");
    reply(wire, b"* LIST () \"/\" INBOX\r\nA3 OK listed\r\n");
    expect(wire, b"E1 EXAMINE \"INBOX\"");
    let epoch = if round < 2 { 701 } else { 702 };
    reply(wire, format!("* OK [UIDVALIDITY {epoch}] valid\r\nE1 OK selected\r\n").as_bytes());
    expect(wire, b"A5 UID SEARCH CHARSET UTF-8 ALL");
    let ids = (1..=50).map(|id| id.to_string()).collect::<Vec<_>>().join(" ");
    reply(wire, format!("* SEARCH {ids}\r\nA5 OK found\r\n").as_bytes());
    let mut commands = 0;
    loop {
        let line = String::from_utf8(read_line(wire).unwrap()).unwrap();
        if line == "A4 LOGOUT" { break }
        if round >= 3 && line.starts_with("V1 UID FETCH ") {
            reply(wire, b"V1 NO previews unavailable\r\n");
            continue;
        }
        commands += 1;
        std::thread::sleep(Duration::from_millis(10));
        let fields = line.split_ascii_whitespace().collect::<Vec<_>>();
        assert_eq!(&fields[1..3], &["UID","FETCH"]);
        assert_eq!(line.contains("HEADER.FIELDS"), round != 1);
        let mut response = String::new();
        for id in fields[3].split(',').rev() {
            let flags = if round == 1 { "\\Seen" } else { "" };
            if line.contains("HEADER.FIELDS") {
                let headers = format!("Subject: Test {epoch}/{id}\r\nFrom: sender@example.test\r\n\r\n");
                response += &format!("* {id} FETCH (FLAGS ({flags}) BODY[HEADER.FIELDS (FROM TO SUBJECT DATE MESSAGE-ID IN-REPLY-TO REFERENCES CONTENT-TYPE)] {{{}}}\r\n{headers} UID {id})\r\n", headers.len());
            } else {
                assert!(line.ends_with("(UID FLAGS)"));
                response += &format!("* {id} FETCH (UID {id} FLAGS ({flags}))\r\n");
            }
        }
        response += &format!("{} OK fetched\r\n", fields[0]);
        reply(wire, response.as_bytes());
    }
    assert_eq!(commands, 1, "The whole visible page fits in a single FETCH");
}

pub(in crate::bridge::mail) async fn serve_empty(accepted: bool) -> (u16, JoinHandle<()>) {
    serve_scenario(Security::Tls, None, false, false, false, 1, None, Some(FolderAction::Empty(accepted))).await
}

async fn serve_scenario(
    security: Security,
    gate: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    indexed: bool,
    search: bool,
    read: bool,
    edit_count: usize,
    mut archive: Option<oneshot::Sender<Vec<u8>>>,
    folder_edit: Option<FolderAction>,
) -> (u16, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let worker = tokio::spawn(async move {
        let mut gate = gate;
        // The catalogue and the analysis have independent read proofs.
        let edits = edit_count > 0;
        let rounds = if edits {
            0..edit_count
        } else if read && gate.is_none() {
            // The browser opens one exact message without running an agent search.
            1..2
        } else if indexed || read {
            0..3
        } else {
            0..1
        };
        for round in rounds {
            let gate = gate.take();
            let archive = archive.take();
            let (socket, _) = timeout(
                Duration::from_secs(if read || edits || archive.is_some() {
                    25
                } else {
                    5
                }),
                listener.accept(),
            )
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
                let keys = ServerConfig::builder_with_provider(Arc::new(crate::core::tls::provider()))
                    .with_safe_default_protocol_versions().unwrap().with_no_client_auth()
                    .with_single_cert(vec![certificate()], PrivateKeyDer::try_from(
                        include_bytes!("../../../../../core/tls/tests/unit/fixtures/synthetic-key.der").as_slice(),
                    ).unwrap()).unwrap();
                let mut wire = BufReader::new(StreamOwned::new(ServerConnection::new(Arc::new(keys)).unwrap(), socket));
                if security == Security::Tls {
                    reply(&mut wire, b"* OK fixture\r\n");
                }
                expect(&mut wire, b"A1 LOGIN \"fixture@example.test\" \"synthetic secret\"");
                reply(&mut wire, b"A1 OK accepted\r\n");
                expect(&mut wire, b"A2 NOOP");
                reply(&mut wire, b"A2 OK\r\n");
                if indexed {
                    expect(&mut wire, b"A3 EXAMINE INBOX");
                    reply(&mut wire, b"* OK [UIDVALIDITY 701] stable\r\nA3 OK [READ-ONLY] selected\r\n");
                    expect(&mut wire, b"A5 UID SEARCH UID 23");
                    reply(&mut wire, b"* SEARCH 23\r\nA5 OK found\r\n");
                    expect(&mut wire, b"A4 LOGOUT");
                    return;
                }
                if let Some(FolderAction::Page) = folder_edit {
                    return page_round(&mut wire, round);
                }
                if let Some(FolderAction::Idle) = folder_edit {
                    expect(&mut wire, b"I1 CAPABILITY");
                    reply(&mut wire, b"* CAPABILITY IMAP4rev1 IDLE\r\nI1 OK\r\n");
                    expect(&mut wire, b"I2 EXAMINE INBOX");
                    reply(&mut wire, b"* 4 EXISTS\r\nI2 OK\r\n");
                    expect(&mut wire, b"I3 IDLE");
                    reply(&mut wire, b"+ listening\r\n* OK heartbeat\r\n* 5 EXISTS\r\n");
                    expect(&mut wire, b"DONE");
                    return;
                }
                if let Some(FolderAction::Empty(accepted)) = folder_edit {
                    expect(&mut wire, b"A3 LIST \"\" *");
                    reply(&mut wire, b"* LIST (\\Junk) \"/\" Spam\r\n* LIST () \"/\" Notes\r\nA3 OK listed\r\n");
                    if accepted {
                        expect(&mut wire, b"P1 CAPABILITY");
                        reply(&mut wire, b"* CAPABILITY IMAP4rev1 UIDPLUS\r\nP1 OK capabilities\r\n");
                        expect(&mut wire, b"P2 SELECT \"Spam\"");
                        reply(&mut wire, b"* 1 EXISTS\r\n* OK [UIDVALIDITY 701] stable\r\n* OK [UIDNEXT 24] next\r\nP2 OK [READ-WRITE] selected\r\n");
                        expect(&mut wire, b"P3 UID STORE 1:23 +FLAGS.SILENT (\\Deleted)");
                        reply(&mut wire, b"* 2 EXISTS\r\nP3 OK marked\r\n");
                        expect(&mut wire, b"P4 UID EXPUNGE 1:23");
                        reply(&mut wire, b"* 1 EXPUNGE\r\nP4 OK removed\r\n");
                        expect(&mut wire, b"P5 UID SEARCH UID 1:23");
                        reply(&mut wire, b"* SEARCH\r\nP5 OK verified\r\n");
                    }
                    expect(&mut wire, b"A4 LOGOUT");
                    return;
                }
                if let Some(FolderAction::Edit(command, accepted)) = folder_edit {
                    if round == 0 {
                        expect(&mut wire, b"A3 LIST \"\" *");
                        reply(&mut wire, b"* LIST () \"/\" INBOX\r\n* LIST () \"/\" Notes\r\n* LIST () \"/\" Notes/Todo\r\nA3 OK listed\r\n");
                    } else {
                        expect(&mut wire, command);
                        if accepted { reply(&mut wire, b"A3 OK updated\r\n"); }
                        else { reply(&mut wire, b"A3 NO refused\r\n"); }
                    }
                    expect(&mut wire, b"A4 LOGOUT");
                    return;
                }
                expect(&mut wire, b"A3 LIST \"\" *");
                if let Some(output)=archive{
                    reply(&mut wire,b"* LIST (\\Sent) \"/\" Sent\r\nA3 OK listed\r\n");
                    expect(&mut wire,b"E1 EXAMINE \"Sent\"");
                    reply(&mut wire,b"* OK [UIDVALIDITY 701] stable\r\nE1 OK selected\r\n");
                    let search=read_line(&mut wire).unwrap();
                    assert!(search.starts_with(b"V1 UID SEARCH HEADER Message-ID \"<galaris-"));
                    reply(&mut wire,b"* SEARCH\r\nV1 OK checked\r\n");
                    let append=read_line(&mut wire).unwrap();
                    let (command,size)=literal_size(&append).unwrap();
                    assert_eq!(command.trim_ascii_end(),b"P1 APPEND \"Sent\" (\\Seen)");
                    assert!(size<65536);
                    reply(&mut wire,b"+ transmit\r\n");
                    let mut mime=vec![0;size];
                    wire.read_exact(&mut mime).unwrap();
                    output.send(mime).unwrap();
                    expect(&mut wire,b"");
                    reply(&mut wire,b"P1 OK appended\r\n");
                    expect(&mut wire,&search);
                    reply(&mut wire,b"* SEARCH 18\r\nV1 OK checked\r\n");
                    expect(&mut wire,b"A4 LOGOUT");
                    return
                }
                if edits{return edit_round(&mut wire,round)}
                if search{
                    reply(&mut wire,b"* LIST () \"/\" INBOX\r\nA3 OK listed\r\n");
                    expect(&mut wire,b"E1 EXAMINE \"INBOX\"");
                    reply(&mut wire,b"* OK [UIDVALIDITY 701] stable\r\nE1 OK [READ-ONLY] selected\r\n");
                    if round > 0 && !(round == 1 && matches!(folder_edit, Some(FolderAction::MissingReceipt))) {
                        let raw=b"Subject: =?utf-8?Q?Test_de_r=C3=A9ception?=\r\nFrom: Sender <sender@example.test>\r\nTo: fixture@example.test\r\nMessage-ID: <test-23@example.test>\r\nContent-Type: multipart/mixed; boundary=test\r\n\r\n--test\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nhello world\r\n--test\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"demo file.txt\"\r\nContent-Transfer-Encoding: base64\r\n\r\naGk=\r\n--test--\r\n";
                        expect(&mut wire,b"B1 UID FETCH 23 (UID FLAGS BODY.PEEK[])");
                        reply(&mut wire,format!("* 4 FETCH (UID 23 FLAGS (\\Flagged) BODY[] {{{}}}\r\n",raw.len()).as_bytes());
                        reply(&mut wire,raw);
                        reply(&mut wire,b")\r\nB1 OK fetched\r\n");
                        expect(&mut wire,b"A4 LOGOUT");
                        return;
                    }
                    if gate.is_some() {
                        expect(&mut wire,b"A5 UID SEARCH CHARSET UTF-8 SUBJECT \"Test\" SINCE 01-Feb-2025 UNSEEN");
                        reply(&mut wire,b"* SEARCH 17 23 23\r\nA5 OK found\r\n");
                    }
                    expect(&mut wire,b"F0 UID FETCH 23 (UID FLAGS BODY.PEEK[HEADER.FIELDS (FROM TO SUBJECT DATE MESSAGE-ID IN-REPLY-TO REFERENCES CONTENT-TYPE)])");
                    if let Some((observed, permit)) = gate {
                        observed.send(()).unwrap();
                        permit.blocking_recv().unwrap();
                    }
                    let headers=b"Subject: =?utf-8?Q?Test_de_r=C3=A9ception?=\r\nFrom: Sender <sender@example.test>\r\nTo: fixture@example.test\r\nMessage-ID: <test-23@example.test>\r\nContent-Type: multipart/mixed; boundary=test\r\n\r\n";
                    reply(&mut wire,format!("* 4 FETCH (FLAGS (\\Flagged) BODY[HEADER.FIELDS (FROM TO SUBJECT DATE MESSAGE-ID IN-REPLY-TO REFERENCES CONTENT-TYPE)] {{{}}}\r\n",headers.len()).as_bytes());
                    reply(&mut wire,headers);
                    reply(&mut wire,b" UID 23)\r\nF0 OK fetched\r\n");
                    expect(&mut wire,b"A4 LOGOUT");
                    return;
                }
                if let Some((observed, permit)) = gate {
                    observed.send(()).unwrap();
                    permit.blocking_recv().unwrap();
                }
                reply(&mut wire, b"* LIST (\\HasNoChildren) \"/\" INBOX\r\n* LIST (\\Sent) NIL \"Envoy&AOk-s\"\r\n* LIST (\\NoSelect) \".\" {11}\r\nOther box/x\r\nA3 OK listed\r\n");
                expect(&mut wire, b"A4 LOGOUT");
            }).await.unwrap();
        }
    });
    (port, worker)
}

fn reply<S: Read + Write>(wire: &mut BufReader<S>, bytes: &[u8]) {
    wire.get_mut().write_all(bytes).unwrap();
    wire.get_mut().flush().unwrap();
}

fn expect<S: Read + Write>(wire: &mut BufReader<S>, expected: &[u8]) {
    // No transcript goes to a panic/log, including when a login mismatches.
    assert!(
        read_line(wire).unwrap() == expected,
        "unexpected IMAP command"
    );
}

pub(crate) async fn serve_smtp(
    start_tls: bool,
    expect_call: bool,
) -> (u16, JoinHandle<()>, oneshot::Sender<()>) {
    serve_submission(start_tls, expect_call, None).await
}

pub(crate) async fn serve_delivery(
    lost: bool,
) -> (u16, JoinHandle<()>, oneshot::Receiver<Vec<u8>>) {
    serve_outgoing(lost, false).await
}

pub(crate) async fn serve_outgoing(
    lost: bool,
    replying: bool,
) -> (u16, JoinHandle<()>, oneshot::Receiver<Vec<u8>>) {
    let (writer, bytes) = oneshot::channel();
    let (port, worker, _) = serve_submission(true, true, Some((writer, lost, replying))).await;
    (port, worker, bytes)
}

async fn serve_submission(
    start_tls: bool,
    expect_call: bool,
    delivery: Option<(oneshot::Sender<Vec<u8>>, bool, bool)>,
) -> (u16, JoinHandle<()>, oneshot::Sender<()>) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (done, completed) = oneshot::channel();
    let worker = tokio::spawn(async move {
        if !expect_call {
            tokio::select! {
                biased;
                _=listener.accept()=>panic!("SMTP accessed without authority"),
                _=completed=>return,
            }
        }
        let (socket, _) = timeout(
            Duration::from_secs(if delivery.is_some() { 25 } else { 8 }),
            listener.accept(),
        )
        .await
        .unwrap()
        .unwrap();
        let socket = socket.into_std().unwrap();
        tokio::task::spawn_blocking(move || {
            socket.set_nonblocking(false).unwrap();
            let socket = DeadlineIo {
                socket,
                deadline: Instant::now() + Duration::from_secs(5),
            };
            let socket = if start_tls {
                let mut wire = BufReader::new(socket);
                reply(&mut wire, b"220 test\r\n");
                expect(&mut wire, b"EHLO [127.0.0.1]");
                reply(&mut wire, b"250-test\r\n250 STARTTLS\r\n");
                expect(&mut wire, b"STARTTLS");
                reply(&mut wire, b"220 negotiate TLS\r\n");
                assert!(wire.buffer().is_empty());
                wire.into_inner()
            } else {
                socket
            };
            let keys = ServerConfig::builder_with_provider(Arc::new(
                crate::core::tls::provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![certificate()],
                PrivateKeyDer::try_from(include_bytes!("../../../../../core/tls/tests/unit/fixtures/synthetic-key.der").as_slice())
                    .unwrap(),
            )
            .unwrap();
            let mut wire = BufReader::new(StreamOwned::new(
                ServerConnection::new(Arc::new(keys)).unwrap(),
                socket,
            ));
            if !start_tls {
                reply(&mut wire, b"220 fixture\r\n");
            }
            expect(&mut wire, b"EHLO [127.0.0.1]");
            if start_tls {
                reply(&mut wire, b"250-test\r\n250 AUTH PLAIN\r\n");
                let password = STANDARD.encode(b"\0fixture@example.test\0synthetic secret");
                expect(&mut wire, format!("AUTH PLAIN {password}").as_bytes());
            } else {
                reply(&mut wire, b"250-test\r\n250 AUTH LOGIN\r\n");
                expect(&mut wire, b"AUTH LOGIN");
                reply(&mut wire, b"334 user\r\n");
                expect(
                    &mut wire,
                    STANDARD.encode(b"fixture@example.test").as_bytes(),
                );
                reply(&mut wire, b"334 password\r\n");
                expect(&mut wire, STANDARD.encode(b"synthetic secret").as_bytes());
            }
            reply(&mut wire, b"235 accepted\r\n");
            if let Some((observed, lost, replying)) = delivery {
                expect(&mut wire, b"MAIL FROM:<fixture@example.test>");
                reply(&mut wire, b"250 sender\r\n");
                expect(
                    &mut wire,
                    if replying {
                        b"RCPT TO:<sender@example.test>"
                    } else {
                        b"RCPT TO:<owner@example.test>"
                    },
                );
                reply(&mut wire, b"250 accepted\r\n");
                expect(
                    &mut wire,
                    if replying {
                        b"RCPT TO:<extra@example.test>"
                    } else {
                        b"RCPT TO:<blind@example.test>"
                    },
                );
                reply(&mut wire, b"550 refused\r\n");
                expect(&mut wire, b"DATA");
                reply(&mut wire, b"354 send\r\n");
                let mut mime = Vec::new();
                loop {
                    let line = read_line(&mut wire).unwrap();
                    if line == b"." {
                        break;
                    }
                    mime.extend_from_slice(&line);
                    mime.extend_from_slice(b"\r\n");
                }
                observed.send(mime).unwrap();
                if lost {
                    return;
                }
                reply(&mut wire, b"250 accepted\r\n");
                expect(&mut wire, b"QUIT");
                return;
            }
            expect(&mut wire, b"NOOP");
            reply(&mut wire, b"250 ok\r\n");
            expect(&mut wire, b"QUIT");
        })
        .await
        .unwrap();
    });
    (port, worker, done)
}

pub(crate) async fn serve_flags() -> (u16, JoinHandle<()>) {
    serve_scenario(Security::Tls, None, false, false, false, 1, None, None).await
}

pub(crate) async fn serve_edits() -> (u16, JoinHandle<()>) {
    serve_with_gate(Security::Tls, None, false, false, false, true).await
}

fn edit_round<S: Read + Write>(wire: &mut BufReader<S>, round: usize) {
    reply(wire,b"* LIST () \"/\" INBOX\r\n* LIST (\\Trash) \"/\" Bin\r\n* LIST (\\Trash) \"/\" OtherBin\r\n* LIST () \"/\" Archive\r\nA3 OK listed\r\n");
    expect(wire, b"E1 SELECT \"INBOX\"");
    reply(
        wire,
        b"* OK [UIDVALIDITY 701] stable\r\nE1 OK [READ-WRITE] selected\r\n",
    );
    if round == 0 {
        expect(wire, b"C1 UID STORE 23 +FLAGS.SILENT (\\Seen)");
        reply(wire, b"C1 OK set\r\n");
        expect(wire, b"C2 UID STORE 23 -FLAGS.SILENT (\\Flagged)");
        reply(wire, b"C2 OK cleared\r\n");
        expect(wire, b"C3 UID FETCH 23 (UID FLAGS)");
        reply(
            wire,
            b"* 4 FETCH (FLAGS (\\Flagged) UID 23)\r\n* 4 FETCH (FLAGS (\\Seen) UID 23)\r\nC3 OK fetched\r\n",
        );
    } else {
        expect(wire, b"C1 CAPABILITY");
        if round == 1 {
            reply(wire, b"* CAPABILITY MOVE UIDPLUS\r\nC1 OK listed\r\n");
            expect(wire, b"C2 UID MOVE 23 \"Archive\"");
            reply(
                wire,
                b"* OK [COPYUID 702 23 78] moved\r\nC2 OK [COPYUID 702 23 78] done\r\n",
            );
            expect(wire, b"E1 EXAMINE \"Archive\"");
            reply(wire, b"* OK [UIDVALIDITY 702] stable\r\nE1 OK selected\r\n");
        } else {
            reply(wire, b"* CAPABILITY IMAP4rev1\r\nC1 OK listed\r\n");
            expect(wire, b"C2 UID COPY 23 \"Bin\"");
            reply(wire, b"C2 OK done\r\n");
            expect(wire, b"C3 UID STORE 23 +FLAGS.SILENT (\\Deleted)");
            reply(wire, b"C3 OK done\r\n");
        }
    }
    expect(wire, b"A4 LOGOUT");
}
