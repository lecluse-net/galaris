use super::*;
use tokio::{io::AsyncReadExt, time::{Duration, timeout}};

#[tokio::test]
async fn cancellation_terminates_the_process_waiting_for_auth() {
    // This stand-in deliberately ignores stdin, so merely closing the
    // upload pipe cannot terminate it. Its stdout proves process exit.
    let mut command = Command::new("sh");
    command.args(["-c", r"printf '> AUTH PLAIN\r\n' >&2; printf R; exec sleep 60"])
        .stdout(Stdio::piped());
    let mut child = launch(&mut command).unwrap();
    let mut witness = child.stdout.take().unwrap();
    let request = tokio::spawn(async move {
        submit_message(&mut child, b"synthetic body", true).await
    });
    let mut byte = [0];
    timeout(Duration::from_secs(5), witness.read_exact(&mut byte)).await.unwrap().unwrap();
    assert_eq!(byte, [b'R']);
    request.abort();
    assert!(request.await.is_err_and(|e| e.is_cancelled()));
    assert_eq!(timeout(Duration::from_secs(5), witness.read(&mut byte)).await.unwrap().unwrap(), 0);
}

#[tokio::test]
async fn only_a_rejected_login_before_data_allows_another_mechanism() {
    let run = |script: &'static str| async move {
        let mut command = Command::new("sh");
        command.args(["-c", script]).stdout(Stdio::null());
        let mut child = launch(&mut command).unwrap();
        submit_message(&mut child, b"synthetic body", true).await.unwrap()
    };
    assert!(matches!(run("exit 67").await, Submission::LoginRejected(_)));
    assert!(matches!(
        run(r"printf '> MAIL FROM:<test@example.invalid>\r\n' >&2; exec cat").await,
        Submission::NoAuthentication
    ));
    assert!(matches!(
        run(r"printf '> AUTH PLAIN\r\n< 235 OK\r\n' >&2; cat >/dev/null; exit 67").await,
        Submission::Process(code) if code.code() == Some(67)
    ));
}
