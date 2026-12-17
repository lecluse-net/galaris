//! A standard SSH server has no durable supervisor. Drain both streams even
//! when the returned prefix is full, and never retry a missing exit receipt.
use super::*;
use std::io::{ErrorKind, Read};

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Output {
    fn drain(&mut self, stream: &mut ssh2::Stream) -> Result<bool, ReadError> {
        let mut buf = [0; 8192];
        match stream.read(&mut buf) {
            Ok(0) => Ok(false),
            Ok(count) => {
                let take = count.min(OUTPUT_LIMIT - self.bytes.len());
                self.bytes.extend_from_slice(&buf[..take]);
                self.truncated |= take < count;
                Ok(true)
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(false),
            Err(_) => Err(ReadError::Transport),
        }
    }
}

impl Remote<'_> {
    pub(super) fn standard(
        &self,
        path: &Path,
        command: &str,
        timeout: Duration,
    ) -> Result<Value, ReadError> {
        let relative = path
            .strip_prefix(&self.home)
            .map_err(|_| ReadError::UnsafePath)?;
        let cwd = relative.to_str().ok_or(ReadError::InvalidText)?;
        let quoted = super::super::quote(path.to_str().ok_or(ReadError::InvalidText)?);
        let script = format!(
            "cd -- {quoted} && [ \"$(pwd -P)\" = {quoted} ] && exec /bin/bash -c {}",
            super::super::quote(command),
        );
        let session = self.session;
        sftp::set_timeout(session, self.deadline)?;
        let mut channel = session
            .channel_session()
            .map_err(|e| sftp::transport_error(&e))?;
        let started = Instant::now();
        let end = self.deadline.min(started + timeout);
        if self.cancelled.is_cancelled() {
            return Err(ReadError::Timeout);
        }
        channel
            .exec(&script)
            .map_err(|e| sftp::transport_error(&e))?;
        channel.send_eof().map_err(|e| sftp::transport_error(&e))?;
        let mut stdout = Output::default();
        let mut stderr = Output::default();
        let mut out = channel.stream(0);
        let mut err = channel.stderr();
        session.set_blocking(false);
        loop {
            if self.cancelled.is_cancelled() || Instant::now() >= end {
                let _ = channel.close();
                return Err(ReadError::Timeout);
            }
            // Reading just stdout first can deadlock on a full stderr pipe.
            let out_read = stdout.drain(&mut out)?;
            let err_read = stderr.drain(&mut err)?;
            if !out_read && !err_read {
                if channel.eof() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        session.set_blocking(true);
        sftp::set_timeout(session, end)?;
        channel
            .wait_close()
            .map_err(|e| sftp::transport_error(&e))?;
        let status = channel
            .exit_status()
            .map_err(|e| sftp::transport_error(&e))?;
        let signal = channel
            .exit_signal()
            .map_err(|e| sftp::transport_error(&e))?;
        if signal.exit_signal.is_some() {
            return Err(ReadError::Transport);
        }
        Ok(json!({
            "status": if status == 0 { "completed" } else { "failed" },
            "exit_code":status, "run_id":null, "cursor":0,
            "stdout":String::from_utf8_lossy(&stdout.bytes), "stderr":String::from_utf8_lossy(&stderr.bytes),
            "stdout_truncated":stdout.truncated, "stderr_truncated":stderr.truncated,
            "duration_ms":started.elapsed().as_millis() as u64,
            "cwd":if cwd.is_empty() { "." } else { cwd }, "files":[],
        }))
    }
}
