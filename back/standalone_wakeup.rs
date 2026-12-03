//! Commit-bound scheduler hints. The durable scanner remains authoritative.

use std::time::Duration;

use galaris_database::{Settings, notifications::Notifications};
use galaris_task::tree_control::CONTROL_CHANNEL;
use tokio::sync::mpsc;

pub(crate) enum Wake {
    Scan,
    Resume(String),
}

fn hint(payload: &str) -> Option<Wake> {
    if payload == "wake" {
        return Some(Wake::Scan);
    }
    let task = payload.strip_prefix("resume:")?;
    (task.len() == 36
        && task.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
            }
        }))
    .then(|| Wake::Resume(task.to_owned()))
}

pub(crate) fn subscribe(settings: &Settings) -> mpsc::Receiver<Wake> {
    let (sender, receiver) = mpsc::channel(16);
    let settings = settings.clone();
    tokio::spawn(async move {
        loop {
            let connection = tokio::select! {
                _ = sender.closed() => return,
                result = Notifications::connect(&settings, CONTROL_CHANNEL) => result,
            };
            if let Ok(mut connection) = connection {
                // Initial connect and reconnect both recover a missed hint by scanning.
                let _ = sender.try_send(Wake::Scan);
                loop {
                    let message = tokio::select! {
                        _ = sender.closed() => return,
                        result = connection.receive() => result,
                    };
                    let Ok(Some(message)) = message else { break };
                    if let Some(hint) = hint(message.payload()) {
                        // Bursts don't grow memory or impede the committed writer.
                        let _ = sender.try_send(hint);
                    }
                }
            }
            tokio::select! {
                _ = sender.closed() => return,
                _ = tokio::time::sleep(Duration::from_secs(2)) => (),
            }
        }
    });
    receiver
}
