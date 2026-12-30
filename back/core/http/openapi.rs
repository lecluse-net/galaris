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
#[path = "tests/openapi/mod.rs"]
mod tests;
