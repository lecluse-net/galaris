//! Per-request progress includes counts only. Each notification is acknowledged
//! by the owning task before continuing, so a failed lease check cancels I/O.
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Event {
    Resolving,
    Connecting,
    Reached(u16),
    Receiving(usize, Option<usize>),
    Transmitting(usize, usize),
    Discover(usize),
    Download(usize, Option<usize>),
}

pub(crate) type Notification = (Event, oneshot::Sender<()>);

tokio::task_local! {
    static OBSERVER: mpsc::Sender<Notification>;
}

pub(crate) fn watch<F: Future>(
    request: F,
) -> (
    impl Future<Output = F::Output>,
    mpsc::Receiver<Notification>,
) {
    let (sender, events) = mpsc::channel(1);
    (OBSERVER.scope(sender, request), events)
}

#[cfg(test)]
async fn observe<F: Future, E>(
    request: F,
    mut notify: impl AsyncFnMut(Event) -> Result<(), E>,
) -> Result<F::Output, E> {
    let (operation, mut events) = watch(request);
    tokio::pin!(operation);
    loop {
        tokio::select! {
            result = &mut operation => return Ok(result),
            Some((event, resume)) = events.recv() => {
                notify(event).await?;
                let _ = resume.send(());
            }
        }
    }
}

pub(super) async fn report(event: Event) {
    if let Ok(sender) = OBSERVER.try_with(Clone::clone) {
        notify(&sender, event).await;
    }
}

async fn notify(sender: &mpsc::Sender<Notification>, event: Event) -> bool {
    let (resume, permit) = oneshot::channel();
    sender.send((event, resume)).await.is_ok() && permit.await.is_ok()
}

/// Hyper may consume the body on another task. Carry the observer explicitly
/// and stop releasing chunks when the owner loses its lease or is cancelled.
pub(super) fn upload(content: &[u8]) -> reqwest::Body {
    const CHUNK: usize = 64 * 1024;
    let Ok(sender) = OBSERVER.try_with(Clone::clone) else {
        return content.to_vec().into();
    };
    let content = axum::body::Bytes::copy_from_slice(content);
    reqwest::Body::wrap_stream(futures_util::stream::unfold(
        (content, 0usize, sender),
        |(content, offset, sender)| async move {
            let total = content.len();
            if offset >= total {
                return None;
            }
            if offset > 0 && !notify(&sender, Event::Transmitting(offset, total)).await {
                return Some((
                    Err(std::io::Error::from(std::io::ErrorKind::Interrupted)),
                    (content, total, sender),
                ));
            }
            let end = (offset + CHUNK).min(total);
            Some((Ok(content.slice(offset..end)), (content, end, sender)))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};

    #[tokio::test]
    async fn uploads_keep_their_bytes_and_abort_when_the_observer_loses_authority() {
        let input = vec![42u8; 170_000];
        let transmit = || async {
            let body = Body::new(upload(&input));
            tokio::spawn(to_bytes(body, input.len())).await.unwrap()
        };
        let mut completed = 0;
        let bytes = observe(transmit(), async |event| {
            let Event::Transmitting(sent, total) = event else {
                panic!("unexpected phase")
            };
            assert_eq!(total, input.len());
            assert!(sent > completed && sent < total);
            completed = sent;
            Ok::<_, ()>(())
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(bytes.as_ref(), input.as_slice());
        assert_ne!(completed, 0);
        let aborted = observe(transmit(), async |_| Err("stale")).await;
        assert!(matches!(aborted, Err("stale")));
    }
}
