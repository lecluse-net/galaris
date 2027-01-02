//! Replace DNS and the HTTP peer for one async scope. Requests traverse the
//! real provider, per-hop network checks, credential policy and reqwest builder.
use std::cell::{Cell, RefCell};

use super::*;
use crate::bridge::calendar::{Provider, caldav};
use reqwest::{Request as Outgoing, RequestBuilder, Response as Incoming};

#[path = "fixture/dav.rs"]
mod dav;
#[path = "fixture/native.rs"]
mod native;

const ICS: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:fixture@example.test\r\nDTSTAMP:20261114T120000Z\r\nDTSTART:20261115T120000Z\r\nDTEND:20261115T130000Z\r\nSUMMARY:Fixture\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

type Peer = Box<dyn FnMut(Outgoing) -> Incoming + Send>;
tokio::task_local! {
    static HTTP: RefCell<Peer>;
    static REFUSE_NEXT_RESOLUTION: Cell<bool>;
}

pub(super) fn active() -> bool {
    HTTP.try_with(|_| ()).is_ok()
}

pub(super) fn resolve(name: &str, port: u16) -> Vec<SocketAddr> {
    let mut answers = vec![SocketAddr::new(
        if name == "private.example.test" {
            Ipv4Addr::new(10, 20, 30, 40).into()
        } else {
            Ipv4Addr::new(1, 1, 1, 1).into()
        },
        port,
    )];
    if REFUSE_NEXT_RESOLUTION.with(|flag| flag.replace(false)) {
        answers.push(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port));
    }
    answers
}

pub(super) async fn send(outgoing: RequestBuilder) -> Result<Incoming, reqwest::Error> {
    if active() {
        let request = outgoing.build()?;
        Ok(HTTP.with(|peer| peer.borrow_mut()(request)))
    } else {
        outgoing.send().await
    }
}

pub(crate) async fn exercise(
    handler: impl FnMut(Outgoing) -> Incoming + Send + 'static,
    task: impl Future<Output = ()>,
) {
    REFUSE_NEXT_RESOLUTION
        .scope(
            Cell::new(false),
            HTTP.scope(RefCell::new(Box::new(handler)), task),
        )
        .await;
}

pub(crate) fn reply(status: u16, body: impl Into<String>) -> Incoming {
    axum::http::Response::builder()
        .status(status)
        .body(body.into())
        .unwrap()
        .into()
}

fn redirect(location: &str) -> Incoming {
    axum::http::Response::builder()
        .status(302)
        .header(header::LOCATION, location)
        .body(String::new())
        .unwrap()
        .into()
}

fn content(request: &Outgoing) -> &[u8] {
    request.body().and_then(reqwest::Body::as_bytes).unwrap()
}

#[tokio::test]
async fn distinct_redirects_continue_until_completion_or_a_cycle() {
    let source = parse_https("https://private.example.test/0").unwrap();
    let provider = Provider::new("ical", Authorization::None, &crate::CALENDAR_TEST_CODEC).unwrap();
    for cycle in [false, true] {
        let mut n = 0;
        exercise(
            move |_| {
                n += 1;
                if n < 10 {
                    redirect(&format!("/{n}"))
                } else if cycle {
                    redirect("/4")
                } else {
                    reply(200, ICS)
                }
            },
            async {
                let result = provider.fetch(&source).await;
                if cycle {
                    assert!(matches!(
                        result,
                        Err(caldav::Error::Transport(Error::Redirect))
                    ));
                } else {
                    assert_eq!(result.unwrap().unwrap().content, ICS.as_bytes());
                }
            },
        )
        .await;
    }
}

#[tokio::test]
async fn subscriptions_recheck_every_dns_answer_and_never_redirect_credentials() {
    let mut count = 0;
    exercise(
        move |request| {
            count += 1;
            assert_eq!(request.method(), Method::GET);
            match count {
                1 | 3 => {
                    assert_eq!(request.headers()[header::AUTHORIZATION], "Bearer synthetic");
                    if count == 3 {
                        REFUSE_NEXT_RESOLUTION.with(|flag| flag.set(true));
                    }
                    redirect("https://other.example.test/feed.ics")
                }
                2 => {
                    assert!(request.headers().get(header::AUTHORIZATION).is_none());
                    reply(200, ICS)
                }
                _ => panic!("a single forbidden DNS answer must prevent the next HTTP request"),
            }
        },
        async {
            let url = parse_https("https://private.example.test/feed.ics").unwrap();
            let provider = Provider::new("ical", Authorization::Bearer("synthetic"), &crate::CALENDAR_TEST_CODEC).unwrap();
            let feed = provider.fetch(&url).await.unwrap().unwrap();
            assert_eq!(feed.content, ICS.as_bytes());
            assert_eq!(feed.final_url.host_str(), Some("other.example.test"));
            assert!(matches!(
                provider.fetch(&url).await,
                Err(caldav::Error::Transport(Error::DisallowedAddress))
            ));
        },
    )
    .await;
}
