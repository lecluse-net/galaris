//! Bounded remote MCP session for a positively admitted read.

use super::{Mode, Remote, Request, Transport, client_builder, event_stream, read_reply, remote};
use reqwest::{Url, header::HeaderMap};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

const CALL_ID: u64 = 10_000;
const REPLY_LIMIT: usize = 512 * 1024;

pub(crate) struct ReadClient {
    remote: Remote,
    session: Session,
    deadline: Instant,
    close_deadline: Instant,
}

enum Session {
    Streamable(Mode),
    Sse(Box<event_stream::Session>),
}

impl ReadClient {
    pub(crate) async fn start(
        url: &Url,
        headers: &HeaderMap,
        budget: Duration,
        transport: Transport,
    ) -> Option<Self> {
        Self::start_with_cleanup(url, headers, budget, transport, Duration::ZERO).await
    }

    pub(crate) async fn start_with_cleanup(
        url: &Url,
        headers: &HeaderMap,
        budget: Duration,
        transport: Transport,
        close_grace: Duration,
    ) -> Option<Self> {
        let deadline = Instant::now() + budget;
        let client = client_builder()
            .connect_timeout(Duration::from_secs(3).min(budget))
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .build()
            .ok()?;
        let remote = remote(
            Request {
                url: url.to_string(),
                headers: headers
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()))
                    .collect(),
                client_info: json!({"name":"Galaris", "version":env!("CARGO_PKG_VERSION")}),
                capabilities: json!({}),
            },
            url.clone(),
            client,
            // Use the shared bounded catalogue and SSE frame limits. DNS
            // resolution is independent and still belongs to the configured endpoint.
            true,
        )
        .ok()?;
        let session = match transport {
            Transport::Streamable => {
                Session::Streamable(timeout_at(deadline, remote.negotiate()).await.ok()?.ok()?)
            }
            Transport::Sse => Session::Sse(Box::new(
                timeout_at(deadline, event_stream::Session::open(&remote))
                    .await
                    .ok()?
                    .ok()?,
            )),
        };
        Some(Self {
            remote,
            session,
            deadline,
            close_deadline: deadline + close_grace.min(Duration::from_secs(2)),
        })
    }

    pub(crate) async fn catalogue(&mut self) -> Option<Vec<Value>> {
        let (tools, truncated) = timeout_at(self.deadline, async {
            match &mut self.session {
                Session::Streamable(mode) => self.remote.catalogue(mode).await,
                Session::Sse(session) => session.catalogue(&self.remote).await,
            }
        })
        .await
        .ok()?
        .ok()?;
        (!truncated).then_some(tools)
    }

    pub(crate) async fn call(mut self, name: &str, arguments: Value) -> Option<Value> {
        let reply = if Instant::now() < self.deadline {
            timeout_at(self.deadline, async {
                let params = json!({"name":name,"arguments":arguments});
                match &mut self.session {
                    Session::Streamable(mode) => {
                        let response = self
                            .remote
                            .post(mode, "tools/call", Some(CALL_ID), params)
                            .await?;
                        read_reply(response, CALL_ID, REPLY_LIMIT, true, true, |_| Ok(())).await
                    }
                    Session::Sse(session) => {
                        session
                            .exchange(&self.remote, "tools/call", CALL_ID, params, |_| Ok(()))
                            .await
                    }
                }
            })
            .await
            .ok()
            .and_then(Result::ok)
        } else {
            None
        };
        self.close().await;
        let mut reply = reply?;
        // No retries, continuation, sampling, elicitation, or progress relay.
        let result = reply.get_mut("result")?;
        if result
            .get("resultType")
            .is_some_and(|kind| kind != "complete")
            || serde_json::to_vec(result).ok()?.len() > REPLY_LIMIT
        {
            return None;
        }
        Some(result.take())
    }

    pub(crate) async fn close(self) {
        if let Session::Streamable(mode) = self.session
            && Instant::now() < self.close_deadline
        {
            let _ = timeout_at(self.close_deadline, self.remote.close(&mode)).await;
        }
        // Legacy SSE closes by dropping the same GET stream, with no second POST.
    }
}
