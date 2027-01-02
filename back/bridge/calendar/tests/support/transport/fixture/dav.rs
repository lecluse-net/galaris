use super::*;

fn xml(items: &str) -> Incoming {
    reply(
        207,
        format!(
            r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">{items}</d:multistatus>"#
        ),
    )
}

fn properties(href: &str, values: &str) -> String {
    format!(
        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{values}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
    )
}

#[tokio::test]
async fn icloud_authorizes_only_approved_shards_and_reloads_incremental_changes() {
    let mut step = 0;
    let handler = move |request: Outgoing| {
        step += 1;
        assert_eq!(
            request.headers()[header::AUTHORIZATION],
            "Basic dXNlcjpwYXNz"
        );
        assert_eq!(request.headers()["depth"], "1");
        if step == 1 {
            assert_eq!(request.url().host_str(), Some("caldav.icloud.com"));
            assert_eq!(request.method().as_str(), "PROPFIND");
            return redirect("https://p42-caldav.icloud.com/account/");
        }
        assert_eq!(request.url().host_str(), Some("p42-caldav.icloud.com"));
        let body = std::str::from_utf8(content(&request)).unwrap();
        match step {
            2 => {
                assert_eq!(request.url().path(), "/account/");
                xml(&format!(
                    "{}{}",
                    properties(
                        "/delegated/",
                        "<c:calendar-home-set><d:href>/wrong/</d:href></c:calendar-home-set>"
                    ),
                    properties(
                        "/account/",
                        "<c:calendar-home-set><d:href>/home/</d:href></c:calendar-home-set>"
                    )
                ))
            }
            3 => {
                assert_eq!(request.url().path(), "/home/");
                xml(&properties(
                    "/home/shared/",
                    "<d:resourcetype><c:calendar/></d:resourcetype><d:current-user-privilege-set><d:privilege><d:write/></d:privilege></d:current-user-privilege-set>",
                ))
            }
            4 => {
                assert_eq!(request.method().as_str(), "REPORT");
                assert!(body.contains("<d:sync-token>token&amp;before</d:sync-token>"));
                xml(&format!(
                    "{}<d:response><d:href>/home/shared/old.ics</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response><d:sync-token>token-after</d:sync-token>",
                    properties(
                        "/home/shared/new.ics",
                        "<d:getetag>&quot;new&quot;</d:getetag>"
                    )
                ))
            }
            5 => {
                assert!(
                    body.contains("calendar-multiget") && body.contains("/home/shared/new.ics")
                );
                assert!(!body.contains("old.ics"));
                xml(&properties(
                    "/home/shared/new.ics",
                    &format!(
                        "<d:getetag>&quot;new&quot;</d:getetag><c:calendar-data>{ICS}</c:calendar-data>"
                    ),
                ))
            }
            6 => reply(
                403,
                r#"<d:error xmlns:d="DAV:"><d:valid-sync-token/></d:error>"#,
            ),
            _ => panic!("unexpected request"),
        }
    };
    exercise(handler, async {
        let cloud = Provider::new(
            "icloud",
            Authorization::Basic {
                username: "user",
                password: Some("pass"),
            },
            &crate::CALENDAR_TEST_CODEC,
        )
        .unwrap();
        let calendars = cloud
            .discover(&parse_https("https://caldav.icloud.com/").unwrap())
            .await
            .unwrap();
        assert_eq!(calendars.len(), 1);
        assert!(calendars[0].writable);
        let collection = &calendars[0].href;
        let progress = cloud
            .changes(collection, Some("token&before"))
            .await
            .unwrap();
        assert!(!progress.full);
        assert_eq!(progress.token.as_deref(), Some("token-after"));
        assert_eq!(progress.changes.len(), 2);
        let added = &progress.changes[0];
        assert_eq!(added.etag.as_deref(), Some(r#""new""#));
        assert!(
            std::str::from_utf8(added.content.as_ref().unwrap())
                .unwrap()
                .contains("SUMMARY:Fixture")
        );
        assert!(progress.changes[1].deleted);
        assert!(matches!(
            cloud.changes(collection, progress.token.as_deref()).await,
            Err(caldav::Error::InvalidSyncToken)
        ));
    })
    .await;
}

#[tokio::test]
async fn dav_writes_require_fresh_tags_and_never_repeat_after_redirect_or_conflict() {
    let mut step = 0;
    exercise(
        move |request| {
            step += 1;
            assert_eq!(request.headers()[header::AUTHORIZATION], "Bearer synthetic");
            match step {
                1 => {
                    assert_eq!(request.method(), Method::PUT);
                    assert_eq!(request.headers()[header::IF_NONE_MATCH], "*");
                    assert_eq!(content(&request), ICS.as_bytes());
                    reply(201, "")
                }
                2 => {
                    assert_eq!(request.method(), Method::PUT);
                    assert_eq!(request.headers()[header::IF_MATCH], r#""stale""#);
                    reply(412, "")
                }
                3 => {
                    assert_eq!(request.method(), Method::DELETE);
                    assert_eq!(request.headers()[header::IF_MATCH], r#""current""#);
                    redirect("/other/new.ics")
                }
                4 => {
                    assert_eq!(request.method(), Method::DELETE);
                    assert_eq!(request.url().path(), "/calendar/new.ics");
                    reply(204, "")
                }
                _ => panic!("a failed conditional operation must not be replayed"),
            }
        },
        async {
            let dav = Provider::new("caldav", Authorization::Bearer("synthetic"), &crate::CALENDAR_TEST_CODEC).unwrap();
            let url = parse_https("https://private.example.test/calendar/new.ics").unwrap();
            dav.put(&url, ICS.as_bytes(), None).await.unwrap();
            assert!(matches!(
                dav.put(&url, ICS.as_bytes(), Some(r#"W/"weak""#)).await,
                Err(caldav::Error::Conflict)
            ));
            assert!(matches!(
                dav.put(&url, ICS.as_bytes(), Some(r#""stale""#)).await,
                Err(caldav::Error::Conflict)
            ));
            assert!(matches!(
                dav.remove(&url, r#""current""#).await,
                Err(caldav::Error::Transport(Error::Redirect))
            ));
            dav.remove(&url, r#""current""#).await.unwrap();
        },
    )
    .await;
}

#[tokio::test]
async fn personal_workspace_carddav_preserves_conditional_writes() {
    use caldav::carddav;
    const VCARD: &str = "BEGIN:VCARD\nVERSION:3.0\nFN:Test\nEND:VCARD";
    let mut step = 0;
    exercise(move |request| {
        step += 1;
        assert_eq!(request.headers()[header::AUTHORIZATION],"Basic dXNlcjpwYXNz");
        if step!=1 { assert_eq!(request.url().path(),"/book/A%20One.vcf"); }
        match step {
            1=>{
                assert_eq!(request.method().as_str(),"REPORT");
                assert_eq!(request.headers()["depth"],"1");
                assert!(std::str::from_utf8(content(&request)).unwrap().contains("addressbook-query"));
                xml(&properties("/book/A%20One.vcf",&format!(r#"<d:getetag>&quot;v1&quot;</d:getetag><v:address-data xmlns:v="urn:ietf:params:xml:ns:carddav">{VCARD}</v:address-data>"#)))
            }
            2=>{
                assert_eq!(request.method(),Method::PUT);
                assert_eq!(request.headers()[header::IF_MATCH],r#""v1""#);
                reply(412,"")
            }
            3=>{
                assert_eq!(request.method(),Method::PUT);
                assert_eq!(request.headers()[header::IF_NONE_MATCH],"*");
                assert_eq!(content(&request),VCARD.as_bytes());
                reply(201,"")
            }
            4=>{
                assert_eq!(request.method(),Method::GET);
                axum::http::Response::builder().status(200).header(header::ETAG,r#""v2""#).body(VCARD.to_owned()).unwrap().into()
            }
            5=>{
                assert_eq!(request.method(),Method::DELETE);
                assert_eq!(request.headers()[header::IF_MATCH],r#""v2""#);
                reply(204,"")
            }
            _=>panic!("a stale write must not be replayed"),
        }
    }, async {
        let dav=caldav::Provider{auth:Authorization::Basic{username:"user",password:Some("pass")},icloud:false};
        let base=parse_https("https://private.example.test/book/").unwrap();
        let rows=carddav::list(&dav,&base).await.unwrap();
        assert_eq!(rows[0]["locator"],"A%20One.vcf");
        assert_eq!(rows[0]["vcard"],VCARD);
        let url=base.join(rows[0]["locator"].as_str().unwrap()).unwrap();
        assert!(matches!(carddav::put(&dav,&url,VCARD,rows[0]["etag"].as_str()).await,Err(caldav::Error::Conflict)));
        carddav::put(&dav,&url,VCARD,None).await.unwrap();
        let card=carddav::read(&dav,&url).await.unwrap();
        assert_eq!(card["vcard"],VCARD);
        dav.remove(&url,card["etag"].as_str().unwrap()).await.unwrap();
    }).await;
}
