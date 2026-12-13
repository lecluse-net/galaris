use super::*;

impl WebDav {
    fn member_url(&self, path: &str) -> Result<Url, StatusCode> {
        if path.is_empty()
            || path.contains('\\')
            || path.chars().any(char::is_control)
            || path.split('/').any(|p| matches!(p, "" | "." | ".."))
        {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        let mut url = self.root.clone();
        url.path_segments_mut()
            .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?
            .extend(path.split('/'));
        Ok(url)
    }

    pub(crate) async fn mutate(
        &self,
        source: &Entry,
        name: Option<&str>,
    ) -> Result<(), StatusCode> {
        let url = self.member_url(&source.path)?;
        let etag = source
            .etag
            .as_deref()
            .filter(|v| {
                v.starts_with('"')
                    && v.ends_with('"')
                    && v.len() > 1
                    && !v[1..v.len() - 1].contains('"')
            })
            .ok_or(StatusCode::CONFLICT)?;
        let mut request = if let Some(name) = name {
            if name.contains('/') || name.is_empty() {
                return Err(StatusCode::UNPROCESSABLE_ENTITY);
            }
            let path = source
                .path
                .rsplit_once('/')
                .map_or_else(|| name.to_owned(), |(parent, _)| format!("{parent}/{name}"));
            let destination = self.member_url(&path)?;
            self.client
                .request(Method::from_bytes(b"MOVE").unwrap(), url)
                .header("Destination", destination.as_str())
                .header("Overwrite", "F")
        } else {
            self.client.delete(url)
        };
        if source.directory {
            request = request.header("Depth", "infinity");
        }
        let response = request
            .header("If-Match", etag)
            .basic_auth(&self.login, Some(&self.password))
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    StatusCode::GATEWAY_TIMEOUT
                } else {
                    StatusCode::BAD_GATEWAY
                }
            })?;
        match response.status() {
            StatusCode::NO_CONTENT | StatusCode::CREATED | StatusCode::OK => Ok(()),
            StatusCode::NOT_FOUND | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(StatusCode::NOT_FOUND)
            }
            StatusCode::PRECONDITION_FAILED | StatusCode::LOCKED | StatusCode::CONFLICT => {
                Err(StatusCode::CONFLICT)
            }
            _ => Err(StatusCode::BAD_GATEWAY),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, http::HeaderMap};
    #[tokio::test]
    async fn rename_requires_a_strong_version_and_refuses_to_replace_a_sibling() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let expected = format!("{origin}/remote.php/dav/files/demo/Reports/June%20Notes.txt");
        let router = Router::new().fallback(move |method: Method, headers: HeaderMap| async move {
            assert_eq!(method.as_str(), "MOVE");
            assert_eq!(headers["if-match"], "\"v1\"");
            assert_eq!(headers["destination"].to_str().unwrap(), expected);
            assert_eq!(headers["overwrite"], "F");
            StatusCode::PRECONDITION_FAILED
        });
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = WebDav::new(&origin, "demo".into(), "synthetic".into()).unwrap();
        let mut item = Entry {
            path: "Reports/sample.txt".into(),
            directory: false,
            size: 4,
            mime: "text/plain".into(),
            modified: None,
            etag: Some("\"v1\"".into()),
        };
        assert_eq!(
            client.mutate(&item, Some("June Notes.txt")).await,
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(
            client.mutate(&item, Some("../away")).await,
            Err(StatusCode::UNPROCESSABLE_ENTITY)
        );
        item.etag = Some("W/\"weak\"".into());
        assert_eq!(client.mutate(&item, None).await, Err(StatusCode::CONFLICT));
        server.abort();
    }
}
