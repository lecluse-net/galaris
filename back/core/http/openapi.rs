//! The migration baseline is the public FastAPI contract at 7bd5bef2.
//! Keep the wire types in public.json independent of any deployed Python image.
//! New public methods belong with their request and response schemas there.
use axum::{
    Router,
    body::{Body, Bytes},
    extract::MatchedPath,
    http::{Request, StatusCode, header},
    middleware::{self, Next},
    response::Html,
    routing::get,
};
use serde_json::Value;
use std::collections::BTreeSet;
use tower_service::Service;

pub(crate) async fn attach(
    app: Router,
    name: &str,
    aliases: &[(&str, &str)],
) -> Result<Router, serde_json::Error> {
    let title = format!("{name} - Public API");
    let mut schema: Value = serde_json::from_str(include_str!("openapi/public.json"))?;
    schema["info"]["title"] = Value::String(title.clone());
    retain_mounted(&app, &mut schema, aliases).await;
    let bytes = Bytes::from(serde_json::to_vec(&schema)?);
    let html = Html(Bytes::from(
        include_str!("openapi/swagger.html").replace(
            "{{title}}",
            &title
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;"),
        ),
    ));
    Ok(app
        .route(
            "/api/openapi.json",
            get(move || async move { ([(header::CONTENT_TYPE, "application/json")], bytes) }),
        )
        .route("/api/docs", get(move || async move { html })))
}

async fn mounted(
    probe: &mut Router,
    method: &str,
    path: &str,
    aliases: &[(&str, &str)],
    parameter: &regex::Regex,
) -> bool {
    let uri = parameter.replace_all(path, "1");
    let request = Request::builder()
        .uri(uri.as_ref())
        .method(method.to_ascii_uppercase().as_str())
        .body(Body::empty())
        .expect("valid OpenAPI operation");
    let response = Service::call(probe, request).await.unwrap();
    let Some(matched) = response.extensions().get::<MatchedPath>() else {
        return false;
    };
    // A literal sibling such as /documents/import can also match
    // /documents/{id}. Only the owning domain can declare such an alias.
    let template = parameter.replace_all(matched.as_str(), "1");
    response.status() == StatusCode::NO_CONTENT
        && (template == uri
            || aliases.iter().any(|&(literal, pattern)| {
                path.strip_prefix(literal).is_some_and(|suffix| {
                    matched.as_str().starts_with(pattern)
                        && parameter.replace_all(&format!("{pattern}{suffix}"), "1") == template
                })
            }))
}

async fn enumerated(
    probe: &mut Router,
    method: &str,
    path: &str,
    operation: &Value,
    parameter: &regex::Regex,
) -> bool {
    // Some path enums are implemented with a separate router per value.
    // Every declared value must have its own matching route.
    for spec in operation["parameters"].as_array().into_iter().flatten() {
        if spec["in"] != "path" {
            continue;
        }
        let (Some(name), Some(values)) = (spec["name"].as_str(), spec["schema"]["enum"].as_array())
        else {
            continue;
        };
        let token = format!("{{{name}}}");
        if values.is_empty() || !path.contains(&token) {
            continue;
        }
        for value in values {
            let Some(value) = value.as_str() else {
                return false;
            };
            if !mounted(probe, method, &path.replace(&token, value), &[], parameter).await {
                return false;
            }
        }
        return true;
    }
    false
}

async fn retain_mounted(app: &Router, schema: &mut Value, aliases: &[(&str, &str)]) {
    // Match only the router shape. This layer consumes the request without
    // entering authentication, domain handlers or service proxies. Install
    // the method fallback last to distinguish 405s on shared paths.
    let mut probe = app
        .clone()
        .route_layer(middleware::from_fn(
            |path: MatchedPath, _: Request<Body>, _: Next| async move {
                (axum::Extension(path), StatusCode::NO_CONTENT)
            },
        ))
        .method_not_allowed_fallback(|| async { StatusCode::METHOD_NOT_ALLOWED })
        .fallback(|| async { StatusCode::NOT_FOUND });
    let paths = schema["paths"]
        .as_object_mut()
        .expect("public OpenAPI paths");
    let parameter = regex::Regex::new(r"\{[^}]+\}").unwrap();
    for (path, operations) in paths.iter_mut() {
        let Some(methods) = operations.as_object_mut() else {
            continue;
        };
        for (method, operation) in methods.iter_mut() {
            if !path.starts_with("/api/")
                || operation["tags"].as_array().is_some_and(|tags| {
                    tags.iter()
                        .any(|tag| tag.as_str().is_some_and(|t| t.starts_with("internal-")))
                })
            {
                *operation = Value::Null;
                continue;
            }
            if !mounted(&mut probe, method, path, aliases, &parameter).await
                && !enumerated(&mut probe, method, path, operation, &parameter).await
            {
                *operation = Value::Null;
            }
        }
        methods.retain(|_, op| !op.is_null());
    }
    paths.retain(|_, methods| methods.as_object().is_some_and(|m| !m.is_empty()));
    // Drop types belonging solely to omitted operations. Walk transitively
    // because request bodies can contain recursive references.
    let mut pending = Vec::new();
    references(&schema["paths"], &mut pending);
    let types = schema["components"]["schemas"]
        .as_object_mut()
        .expect("public types");
    let mut keep = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if keep.insert(name.clone())
            && let Some(ty) = types.get(&name)
        {
            references(ty, &mut pending);
        }
    }
    types.retain(|name, _| keep.contains(name));
}

fn references(node: &Value, pending: &mut Vec<String>) {
    match node {
        Value::Array(children) => children.iter().for_each(|v| references(v, pending)),
        Value::Object(fields) => fields.values().for_each(|v| references(v, pending)),
        Value::String(s) => {
            if let Some(name) = s.strip_prefix("#/components/schemas/") {
                pending.push(name.to_owned());
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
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
        let mut schema: Value = serde_json::from_str(include_str!("openapi/public.json")).unwrap();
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
}
