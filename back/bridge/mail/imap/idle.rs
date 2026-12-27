//! One read-only IDLE subscription. The caller renews it before 29 minutes.
use super::*;
use std::net::Shutdown;
use tokio::sync::mpsc;

pub(in crate::bridge::mail) struct Subscription {
    stop: TcpStream,
    pub events: mpsc::Receiver<()>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // Wake a blocked read even on shutdown or task cancellation.
        let _ = self.stop.shutdown(Shutdown::Read);
    }
}

pub(in crate::bridge::mail) async fn open(settings: Settings) -> Result<Option<Subscription>, Failure> {
    #[cfg(test)]
    let trust = fixture::trust();
    #[cfg(not(test))]
    let trust = system_client().await?;
    let operation_timeout = settings.operation_timeout;
    let username = quoted(&settings.username)?;
    let password = quoted(&settings.password)?;
    let security = settings.security;
    let Some(mut wire) = bounded(settings, trust, move |socket, tls| {
        let mut wire = login(socket, tls, security, username, password)?;
        let mut supported = false;
        command(&mut wire, "I1", "CAPABILITY", |line, _| {
            let upper = line.to_ascii_uppercase();
            if let Some(list) = upper.strip_prefix(b"* CAPABILITY ") {
                supported |= list.split(u8::is_ascii_whitespace).any(|s| s == b"IDLE");
            }
            Ok(())
        })?;
        if !supported {
            let _ = write_command(&mut wire, "A4", "LOGOUT");
            return Ok(None);
        }
        command(&mut wire, "I2", "EXAMINE INBOX", |_, _| Ok(()))?;
        write_command(&mut wire, "I3", "IDLE")?;
        loop {
            let line = read_line(&mut wire)?;
            if line.starts_with(b"+") { break }
            if !line.starts_with(b"* ") || line.to_ascii_uppercase().starts_with(b"* BYE") {
                return Err(Failure::Unavailable)
            }
        }
        Ok(Some(wire))
    }).await? else { return Ok(None) };

    let stop = wire.get_ref().sock.socket.try_clone()?;
    wire.get_mut().sock.deadline = Instant::now() + Duration::from_secs(26 * 60);
    let (tx, events) = mpsc::channel(1);
    // Do not monopolize Tokio's blocking pool with sleeping sockets.
    std::thread::Builder::new().spawn(move || {
        while let Ok(line) = read_line(&mut wire) {
            let upper = line.to_ascii_uppercase();
            let Some(fields) = upper.strip_prefix(b"* ") else { break };
            if fields.starts_with(b"BYE") { break }
            let mut words = fields.split(u8::is_ascii_whitespace);
            if words.next().is_some_and(|s| !s.is_empty() && s.iter().all(u8::is_ascii_digit))
                && matches!(words.next(), Some(b"EXISTS" | b"EXPUNGE" | b"FETCH"))
            {
                // All signals have the same meaning. A pending one is enough.
                if let Err(mpsc::error::TrySendError::Closed(_)) = tx.try_send(()) { break }
            }
        }
        if let Some(deadline) = Instant::now().checked_add(operation_timeout) {
            wire.get_mut().sock.deadline = deadline;
        }
        let _ = wire.get_mut().write_all(b"DONE\r\n");
        let _ = wire.get_mut().flush();
    })?;
    Ok(Some(Subscription { stop, events }))
}
