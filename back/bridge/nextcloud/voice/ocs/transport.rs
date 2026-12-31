use super::super::super::Account;
use crate::core::http::remote_json::response_json;
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, header};
use serde_json::Value;
use std::collections::BTreeMap;
use super::segment;
use url::Url;

pub(super) struct Ocs {
    pub(super) login: String,
    pub(super) password: String,
    pub(super) base: String,
    pub(super) client: Client,
    pub(super) web: bool,
    pub(super) cookies: BTreeMap<String, String>,
}

impl Ocs {
    pub(super) fn new(account: &impl Account) -> Result<Self, ()> {
        Ok(Self {
            login: account.value("login").ok_or(())?,
            password: account.value("password").ok_or(())?,
            base: account.base().to_owned(),
            client: account.client().clone(),
            web: false,
            cookies: BTreeMap::new(),
        })
    }

    fn session(&self, request: RequestBuilder) -> Result<RequestBuilder, ()> {
        if self.cookies.is_empty() {
            return Ok(request);
        }
        let pairs = self
            .cookies
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        let mut cookie = header::HeaderValue::from_str(&pairs).map_err(|_| ())?;
        cookie.set_sensitive(true);
        Ok(request.header(header::COOKIE, cookie))
    }

    // Only keep cookies applicable to the configured mount, on this non-redirecting client.
    fn remember(&mut self, response: &Response) {
        let url = response.url();
        for entry in response.headers().get_all(header::SET_COOKIE) {
            let Ok(raw) = entry.to_str() else { continue };
            let mut fields = raw.split(';').map(str::trim);
            let Some((name, value)) = fields.next().and_then(|s| s.split_once('=')) else {
                continue;
            };
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            {
                continue;
            }
            let mut expired = value.is_empty();
            let mut valid = true;
            for field in fields {
                let (attr, val) = field.split_once('=').unwrap_or((field, ""));
                match attr.to_ascii_lowercase().as_str() {
                    "secure" if url.scheme() != "https" => valid = false,
                    "domain"
                        if !url
                            .host_str()
                            .unwrap_or("")
                            .eq_ignore_ascii_case(val.trim_start_matches('.')) =>
                    {
                        valid = false
                    }
                    "path"
                        if !url
                            .path()
                            .starts_with(&format!("{}/", val.trim_end_matches('/'))) =>
                    {
                        valid = false
                    }
                    "max-age" if val.parse::<i64>().unwrap_or(0) <= 0 => expired = true,
                    _ => {}
                }
            }
            if valid && expired {
                self.cookies.remove(name);
            } else if valid {
                self.cookies.insert(name.into(), value.into());
            }
        }
    }

    pub(super) async fn login_web(&mut self) {
        // App passwords may only support Basic Auth. Never retry a call mutation.
        self.web = self.login_page().await.is_ok();
        if !self.web {
            self.cookies.clear();
        }
    }

    async fn login_page(&mut self) -> Result<(), ()> {
        let login = format!("{}/login", self.base);
        let mut page = crate::core::http::control_request(self.client.get(&login), 20)
            .send()
            .await
            .map_err(|_| ())?
            .error_for_status()
            .map_err(|_| ())?;
        self.remember(&page);
        let mut bytes = Vec::new();
        while let Some(chunk) = page.chunk().await.map_err(|_| ())? {
            bytes.extend_from_slice(&chunk);
        }
        let html = std::str::from_utf8(&bytes).map_err(|_| ())?;
        let token = ["name=\"requesttoken\" value=\"", "data-requesttoken=\""]
            .iter()
            .find_map(|prefix| html.split_once(*prefix)?.1.split_once('"').map(|(s, _)| s))
            .filter(|s| !s.is_empty())
            .ok_or(())?
            .replace("&amp;", "&");
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("user", &self.login)
            .append_pair("password", &self.password)
            .append_pair("requesttoken", &token)
            .finish();
        let origin = Url::parse(&login)
            .map_err(|_| ())?
            .origin()
            .ascii_serialization();
        let request = self
            .session(self.client.post(&login))?
            .header("requesttoken", token)
            .header(header::ORIGIN, origin)
            .header(header::REFERER, &login)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body);
        let response = crate::core::http::control_request(request, 20)
            .send()
            .await
            .map_err(|_| ())?;
        if !matches!(response.status(), StatusCode::FOUND | StatusCode::SEE_OTHER) {
            return Err(());
        }
        let destination = response
            .headers()
            .get(header::LOCATION)
            .ok_or(())?
            .to_str()
            .map_err(|_| ())?;
        let next = response.url().join(destination).map_err(|_| ())?;
        if next.origin() != response.url().origin()
            || next.path().ends_with("/login")
            || next.path().contains("/login/")
        {
            return Err(());
        }
        self.remember(&response);
        (!self.cookies.is_empty()).then_some(()).ok_or(())
    }

    async fn send(&self, method: Method, path: &str) -> Result<Response, ()> {
        self.send_form(method, path, None).await
    }

    async fn send_form(
        &self,
        method: Method,
        path: &str,
        form: Option<&'static str>,
    ) -> Result<Response, ()> {
        let mut request = self
            .client
            .request(
                method.clone(),
                format!("{}/ocs/v2.php/apps/spreed/api/{path}", self.base),
            )
            .header("OCS-APIRequest", "true")
            .header(header::ACCEPT, "application/json");
        if !self.web {
            request = request.basic_auth(&self.login, Some(&self.password));
        }
        if let Some(form) = form {
            request = request
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(form);
        }
        let mut request = self.session(request)?;
        // The cleanup task owns the configured finalization deadline.
        if method != Method::DELETE {
            request = crate::core::http::control_request(request, 20);
        }
        request.send().await.map_err(|_| ())
    }

    pub(super) async fn get(&self, path: &str) -> Result<Value, ()> {
        data(self.send(Method::GET, path).await?).await
    }

    pub(super) async fn active(&mut self, room: &str, active: &mut bool) -> Result<Value, ()> {
        let response = self
            .send(
                Method::POST,
                &format!("v4/room/{}/participants/active", segment(room)),
            )
            .await?;
        // A successful POST may have opened a session even if reading the
        // response body later fails. Never evict a conflicting session (409).
        *active = response.status().is_success();
        self.remember(&response);
        data(response).await
    }

    pub(super) async fn deactivate(&self, room: &str) -> Result<(), ()> {
        data(
            self.send(
                Method::DELETE,
                &format!("v4/room/{}/participants/active", segment(room)),
            )
            .await?,
        )
        .await
        .map(|_| ())
    }

    pub(super) async fn call(&self, method: Method, room: &str) -> Result<Value, ()> {
        self.call_request(method, room, "", None).await
    }

    pub(super) async fn enter(&self, room: &str, outgoing: bool) -> Result<(), ()> {
        let form = if outgoing {
            "flags=3&silent=false&recordingConsent=false"
        } else {
            "flags=3&silent=true&recordingConsent=false"
        };
        self.call_request(Method::POST, room, "", Some(form))
            .await
            .map(drop)
    }

    pub(super) async fn ring(&self, room: &str, attendee: u64) -> Result<(), ()> {
        self.call_request(Method::POST, room, &format!("/ring/{attendee}"), Some(""))
            .await
            .map(drop)
    }

    async fn call_request(
        &self,
        method: Method,
        room: &str,
        path: &str,
        form: Option<&'static str>,
    ) -> Result<Value, ()> {
        let suffix = if method == Method::DELETE {
            "?all=false"
        } else {
            ""
        };
        for version in [4, 3, 1] {
            let response = self
                .send_form(
                    method.clone(),
                    &format!("v{version}/call/{}{path}{suffix}", segment(room)),
                    form,
                )
                .await?;
            if response.status() != StatusCode::NOT_FOUND {
                return data(response).await;
            }
        }
        Err(())
    }
}

async fn data(response: Response) -> Result<Value, ()> {
    let mut payload = response_json(response).await.ok_or(())?;
    let meta = &payload["ocs"]["meta"];
    if meta["status"] == "failure"
        || super::number(&meta["statuscode"]).is_some_and(|code| code >= 400)
    {
        return Err(());
    }
    payload.pointer_mut("/ocs/data").map(Value::take).ok_or(())
}
