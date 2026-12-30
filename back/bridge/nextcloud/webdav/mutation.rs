use super::*;

fn strong(etag: &str) -> Result<&str, StatusCode> {
    etag.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .filter(|s| !s.contains('"'))
        .map(|_| etag)
        .ok_or(StatusCode::CONFLICT)
}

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

    pub(crate) async fn put(
        &self,
        path: &str,
        content: Vec<u8>,
        expected: Option<&str>,
    ) -> Result<Option<String>, StatusCode> {
        let url = self.member_url(path)?;
        let request = self
            .client
            .put(url)
            .basic_auth(&self.login, Some(&self.password));
        let request = match expected {
            Some(version) => request.header("If-Match", strong(version)?),
            None => request.header("If-None-Match", "*"),
        };
        let response = request
            .body(content)
            .send()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        match response.status() {
            StatusCode::NO_CONTENT | StatusCode::CREATED | StatusCode::OK => Ok(response
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)),
            StatusCode::PRECONDITION_FAILED | StatusCode::LOCKED => Err(StatusCode::CONFLICT),
            status => Err(status),
        }
    }

    pub(crate) async fn mutate(
        &self,
        source: &Entry,
        name: Option<&str>,
    ) -> Result<(), StatusCode> {
        let url = self.member_url(&source.path)?;
        let etag = strong(source.etag.as_deref().ok_or(StatusCode::CONFLICT)?)?;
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
#[path = "../tests/webdav/mutation/mod.rs"]
mod tests;
