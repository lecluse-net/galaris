//! A dedicated PostgreSQL session for advisory, commit-bound wakeups.

use std::io::{self, BufRead, Read, Write};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::postgres::{PgListener, PgNotification, PgPoolOptions};
use tokio::sync::oneshot;

use crate::Settings;

const APPLICATION_NAME: &str = "galaris-postgres-listen";
const CONNECT_DEADLINE: Duration = Duration::from_secs(3);

/// One subscription with explicit disconnects. After connecting again, consumers
/// must recheck durable state because PostgreSQL does not retain missed NOTIFYs.
pub struct Notifications {
    listener: PgListener,
}

impl Notifications {
    pub async fn connect(settings: &Settings, channel: &str) -> Result<Self, String> {
        if !valid_channel(channel) {
            return Err("invalid PostgreSQL notification channel".into());
        }
        let options = settings.connect_options(false, APPLICATION_NAME)?;
        let listener = tokio::time::timeout(CONNECT_DEADLINE, async {
            // LISTEN must retain one session. Never borrow or reserve a
            // connection from the application's transaction pool.
            let pool = PgPoolOptions::new()
                .max_connections(1)
                .max_lifetime(None)
                .idle_timeout(None)
                .connect_lazy_with(options);
            let mut listener = PgListener::connect_with(&pool).await?;
            listener.eager_reconnect(false);
            listener.listen(channel).await?;
            Ok(listener)
        })
        .await
        .map_err(|_| "PostgreSQL LISTEN registration timed out".to_owned())?
        .map_err(|error| settings.diagnostic(&error))?;
        Ok(Self { listener })
    }

    /// Return the next message, or return `None` if the session disconnected.
    /// Drop and replace a disconnected subscription before waiting again.
    pub async fn receive(&mut self) -> Result<Option<PgNotification>, sqlx::Error> {
        self.listener.try_recv().await
    }
}

fn valid_channel(channel: &str) -> bool {
    !channel.is_empty()
        && channel.len() <= 63
        && channel.as_bytes()[0].is_ascii_lowercase()
        && channel.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    channel: String,
}

/// Temporary coexistence transport. stdin lifetime owns the subscription.
pub fn run() -> i32 {
    let mut output = io::stdout().lock();
    match serve(&mut output) {
        Ok(()) => 0,
        Err(message) => {
            let _ = send(&mut output, json!({"kind": "error", "message": message}));
            1
        }
    }
}

fn read_request(input: &mut impl BufRead) -> Result<Request, String> {
    let mut frame = Vec::new();
    input
        .take(64 * 1024)
        .read_until(b'\n', &mut frame)
        .map_err(|_| "could not read PostgreSQL LISTEN request".to_owned())?;
    if !frame.ends_with(b"\n") {
        return Err("missing or oversized PostgreSQL LISTEN request".into());
    }
    serde_json::from_slice(&frame).map_err(|_| "invalid PostgreSQL LISTEN request".into())
}

fn send(output: &mut impl Write, frame: Value) -> Result<(), String> {
    serde_json::to_writer(&mut *output, &frame)
        .map_err(|_| "could not write PostgreSQL notification frame".to_owned())?;
    writeln!(output)
        .and_then(|_| output.flush())
        .map_err(|_| "could not flush PostgreSQL notification frame".into())
}

fn serve(output: &mut impl Write) -> Result<(), String> {
    let request = read_request(&mut io::stdin().lock())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start PostgreSQL LISTEN runtime".to_owned())?;
    let (parent, mut ended) = oneshot::channel();
    std::thread::Builder::new()
        .name("postgres-listen-parent".into())
        .spawn(move || {
            let result = loop {
                match io::stdin().read(&mut [0]) {
                    Ok(0) => break Ok(()),
                    Ok(_) => break Err("unexpected PostgreSQL LISTEN input"),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break Err("could not read PostgreSQL LISTEN input"),
                }
            };
            let _ = parent.send(result);
        })
        .map_err(|_| "could not monitor PostgreSQL LISTEN parent".to_owned())?;

    runtime.block_on(async {
        // Publish ready only once LISTEN has taken effect. On disconnect the
        // host starts a fresh process and gets another reconciliation signal.
        let mut listener = tokio::select! {
            biased;
            result = &mut ended => return parent_result(result),
            result = Notifications::connect(&request.database, &request.channel) => result?,
        };
        send(output, json!({"kind": "ready"}))?;
        loop {
            let notification = tokio::select! {
                biased;
                result = &mut ended => return parent_result(result),
                result = listener.receive() => result.map_err(|error| request.database.diagnostic(&error))?,
            };
            let notification = notification.ok_or("PostgreSQL LISTEN session disconnected")?;
            send(output, json!({
                "kind": "notification",
                "channel": notification.channel(),
                "payload": notification.payload(),
            }))?;
        }
    })
}

fn parent_result(
    result: Result<Result<(), &'static str>, oneshot::error::RecvError>,
) -> Result<(), String> {
    result
        .map_err(|_| "lost PostgreSQL LISTEN parent watcher".to_owned())?
        .map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_short_internal_channel_names() {
        assert!(valid_channel("llm_provider_capacity"));
        assert!(valid_channel("a7"));
        for invalid in ["", "8a", "UPPER", "café", "a-b", "a\";SELECT", &"a".repeat(64)] {
            assert!(!valid_channel(invalid));
        }
    }

    #[test]
    fn listener_request_is_bounded_and_does_not_echo_input() {
        let invalid = "synthetic untrusted input";
        assert_eq!(
            read_request(&mut format!("{invalid}\n").as_bytes()).err().unwrap(),
            "invalid PostgreSQL LISTEN request"
        );
        assert!(read_request(&mut vec![b'a'; 64 * 1024 + 8].as_slice()).is_err());
    }
}
