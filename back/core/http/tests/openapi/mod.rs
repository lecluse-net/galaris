use super::*;
use axum::body::to_bytes;

#[tokio::test]
async fn public_openapi_requires_explicit_aliases_and_complete_path_enums() {
    let routes = Router::new()
        .route("/api/items/{kind}/rows/{id}", get(|| async {}))
        .route("/api/items/one/options", get(|| async {}));
    let mut schema = serde_json::json!({
        "paths": {
            "/api/items/one/rows/{row}":{"get":{}, "post":{}},
            "/api/items/other/rows/{row}":{"get":{}},
            "/api/items/{kind}/options":{"get":{"parameters":[
                {"in":"path","name":"kind","schema":{"enum":["one","two"]}}
            ]}}
        },
        "components":{"schemas":{}}
    });
    let aliases = &[("/api/items/one/", "/api/items/{kind}/")];
    let mut incomplete = schema.clone();
    retain_mounted(&routes, &mut incomplete, aliases).await;
    assert_eq!(
        incomplete["paths"],
        serde_json::json!({"/api/items/one/rows/{row}":{"get":{}}})
    );
    let routes = routes.route("/api/items/two/options", get(|| async {}));
    retain_mounted(&routes, &mut schema, aliases).await;
    assert!(schema["paths"]["/api/items/{kind}/options"]["get"].is_object());
}

#[tokio::test]
async fn public_openapi_distinguishes_page_defaults_and_storage_constraints() {
    let routes = Router::new()
        .route("/api/conversations/messages", get(|| async {}))
        .route(
            "/api/conversations/rounds/{round_id}/delivery-resolution",
            axum::routing::post(|| async {}),
        );
    let mut schema: Value = serde_json::from_str(include_str!("../../openapi/public.json")).unwrap();
    let properties = &schema["components"]["schemas"];
    assert_eq!(properties["DeliveryRepair"]["properties"]["evidence"]["maxLength"], 4000);
    assert_eq!(
        properties["WebRtcIceCandidate"]["properties"]["sdp_m_line_index"]["anyOf"][0]["maximum"],
        u16::MAX
    );
    assert_eq!(properties["GraphCamera3d"]["properties"]["target"]["maxItems"], 3);
    retain_mounted(&routes, &mut schema, &[]).await;
    let parameters = schema["paths"]["/api/conversations/messages"]["get"]["parameters"]
        .as_array()
        .unwrap();
    let page = &parameters.iter().find(|p| p["name"] == "page_size").unwrap()["schema"];
    assert_eq!(page["default"], 50);
    assert_eq!(page["minimum"].as_f64(), Some(1.0));
    assert!(page.get("maximum").is_none());
    let evidence = &schema["components"]["schemas"]["ConversationDeliveryResolve"]["properties"]["evidence"];
    assert_eq!(evidence["minLength"], 1);
    assert!(evidence.get("maxLength").is_none());
}

#[tokio::test]
async fn public_openapi_only_advertises_mounted_methods_without_executing_them() {
    async fn unexpected() -> StatusCode {
        panic!("schema discovery invoked a handler");
    }
    let app = Router::new()
        .route("/api/documents/{id}", get(unexpected))
        .route("/internal/probe", get(|| async { "private" }));
    let mut app = attach(app, "A</title><script>1</script>", &[])
        .await
        .unwrap();
    let mut bodies = Vec::new();
    for path in ["/api/openapi.json", "/api/docs"] {
        let response = Service::call(&mut app, Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        bodies.push(to_bytes(response.into_body(), 4_000_000).await.unwrap());
    }
    let schema: Value = serde_json::from_slice(&bodies[0]).unwrap();
    let paths = schema["paths"].as_object().unwrap();
    assert_eq!(paths.len(), 1);
    let document = paths["/api/documents/{document_id}"].as_object().unwrap();
    assert_eq!(document.len(), 1);
    assert!(document["get"]["responses"]["200"].is_object());
    assert!(schema["components"]["schemas"]["AIMessage"].is_null());
    let html = std::str::from_utf8(&bodies[1]).unwrap();
    assert!(!html.contains("<script>1</script>"));
    assert!(html.contains("/api/openapi.json"));
}
