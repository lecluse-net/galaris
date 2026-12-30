#[test]
fn editor_start_reports_supervisor_loss_without_waiting_for_a_socket() {
    let child = Command::new("/bin/false").spawn().unwrap();
    let pid = child.id() as libc::pid_t;
    let missing = Path::new("");
    let error = wait_for_socket(pid, missing, missing).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("supervisor exited during startup")
    );
    // The supervisor was already reaped. ECHILD must not start another wait.
    let error = wait_for_socket(pid, missing, missing).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::ECHILD));
}
