//! Charge only retained frames. A streamed upload releases its share as the
//! consumer drains it, even when the total upload is larger than memory.
use std::{
    pin::Pin,
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    task::{Context, Poll, ready},
};

use axum::{
    body::{Body, Bytes, HttpBody},
    extract::Request,
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use hyper::body::{Frame, SizeHint};

use crate::core::buffers::Reservation;

struct Chunk {
    bytes: Bytes,
    _memory: Reservation,
}

impl AsRef<[u8]> for Chunk {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

struct Metered {
    body: Body,
    exhausted: Arc<AtomicBool>,
}

impl HttpBody for Metered {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let frame = match ready!(Pin::new(&mut self.body).poll_frame(cx)) {
            Some(Ok(frame)) if frame.is_data() => frame,
            other => return Poll::Ready(other),
        };
        let mut memory = Reservation::default();
        let length = frame.data_ref().unwrap().len();
        if !memory.grow(length.saturating_add(size_of::<Chunk>() + size_of::<Bytes>())) {
            self.exhausted.store(true, Ordering::Relaxed);
            return Poll::Ready(Some(Err(axum::Error::new("Insufficient buffer memory"))));
        }
        Poll::Ready(Some(Ok(frame.map_data(|bytes| {
            Bytes::from_owner(Chunk { bytes, _memory: memory })
        }))))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        // Do not invite a collector to preallocate an unverified length.
        let mut hint = SizeHint::new();
        if let Some(upper) = self.body.size_hint().upper() {
            hint.set_upper(upper);
        }
        hint
    }
}

pub(crate) async fn meter(request: Request, next: Next) -> Response {
    if request.body().is_end_stream() {
        return next.run(request).await;
    }
    let exhausted = Arc::new(AtomicBool::new(false));
    let request = request.map(|body| Body::new(Metered { body, exhausted: exhausted.clone() }));
    let response = next.run(request).await;
    if exhausted.load(Ordering::Relaxed) && !response.status().is_success() {
        return (StatusCode::SERVICE_UNAVAILABLE, "Insufficient buffer memory").into_response();
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;

    #[tokio::test]
    async fn chunked_inputs_above_the_old_extractor_limit_arrive_in_full() {
        let data = stream::iter((0..3).map(|i| Ok::<_, std::io::Error>(vec![i; 1 << 20])));
        let body = Body::new(Metered {
            body: Body::from_stream(data),
            exhausted: Arc::default(),
        });
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        assert_eq!(bytes.len(), 3 << 20);
        assert_eq!(bytes[2 << 20], 2);
    }
}
