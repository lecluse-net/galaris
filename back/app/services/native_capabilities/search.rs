//! Browser's search_web uses the installation's SearXNG instance. An account
//! grants access to the tool, never a choice of endpoint or credentials.
use super::*;
use crate::core::params;
use serde_json::{Value, json};
use std::{sync::LazyLock, time::Duration};
use uuid::Uuid;

pub(crate) const SEARCH_WEB: Tool = Tool {
    name: "search_web",
    description: "Search the web through the local SearXNG engine.",
    default: State::Ask,
    conversation: true,
};

pub(crate) fn schema() -> Value {
    json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"],"additionalProperties":false})
}

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) async fn account(
    tx: &mut Tx<'_>,
    agent: i32,
    expected: State,
) -> Result<(i32, i32), InferenceError> {
    if !matches!(expected, State::Enabled | State::Ask) {
        return Err(InferenceError::Forbidden);
    }
    lock_internal_execute(tx).await?;
    lock_active_manager(tx, agent).await?;
    let (service, connection) = lock_native_account(tx, agent, "browser").await?;
    if policy(tx, service, connection, SEARCH_WEB.capability())
        .await?
        .effective_state
        != expected
    {
        return Err(InferenceError::Forbidden);
    }
    Ok((service, connection))
}

pub(crate) async fn enabled(tx: &mut Tx<'_>, agent: i32) -> Result<(i32, i32), InferenceError> {
    account(tx, agent, State::Enabled).await
}

#[cfg(test)]
tokio::task_local! { static TEST_ENDPOINT: String; }

#[cfg(test)]
pub(crate) async fn with_test_endpoint<F: std::future::Future>(
    url: String,
    future: F,
) -> F::Output {
    TEST_ENDPOINT.scope(url, future).await
}

fn endpoint() -> Result<String, InferenceError> {
    #[cfg(test)]
    if let Ok(url) = TEST_ENDPOINT.try_with(Clone::clone) {
        return Ok(url);
    }
    // Compose uses ${APP_NAME:-galaris} for both unset and empty names.
    let name = std::env::var("APP_NAME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "galaris".into());
    if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(format!("http://{name}-search:8080/search"))
}

#[derive(Eq, PartialEq)]
pub(crate) struct Plan {
    endpoint: String,
    query: String,
    language: String,
    locale: String,
    timeout: Duration,
}

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
static MESSAGES: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("search/messages.json")).expect("search messages")
});

impl Plan {
    pub(crate) fn snapshot(&self) -> Value {
        json!({"endpoint":self.endpoint,"language":self.language,
            "locale":self.locale,"timeout":self.timeout.as_secs()})
    }

    pub(crate) async fn prepare(
        tx: &mut Tx<'_>,
        work: Uuid,
        arguments: &Value,
    ) -> Result<Self, InferenceError> {
        let locale:String=sqlx::query_scalar("SELECT lower(coalesce(nullif(btrim(w.data->>'language'),''),u.language,'en'))
            FROM public.work w LEFT JOIN public.users u ON u.id=w.requester_user_id WHERE w.id=$1 AND w.deleted_at IS NULL")
            .bind(work).fetch_one(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
        Self::for_language(tx, &locale, arguments).await
    }

    pub(crate) async fn for_requester(
        tx: &mut Tx<'_>,
        requester: i32,
        arguments: &Value,
    ) -> Result<Self, InferenceError> {
        let locale = crate::core::user::lock_active_language(tx, requester).await
            .map_err(|_| InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
        Self::for_language(tx, &locale.to_ascii_lowercase(), arguments).await
    }

    pub(crate) async fn for_language(
        tx: &mut Tx<'_>,
        locale: &str,
        arguments: &Value,
    ) -> Result<Self, InferenceError> {
        let query = arguments["query"]
            .as_str()
            .filter(|q| !q.trim().is_empty() && arguments.as_object().is_some_and(|o| o.len() == 1))
            .ok_or(InferenceError::InvalidRequest(
                "Provide a nonempty search query.",
            ))?;
        let stored = params::lock_stored_values(tx, &["SEARCH_DEFAULT_LANGUAGE", "SEARCH_TIMEOUT"])
            .await
            .map_err(|_| InferenceError::Storage)?;
        let value = |name: &str| {
            params::normalized_runtime_value(name, stored.get(name).and_then(Option::as_deref))
        };
        Ok(Self {
            endpoint: endpoint()?,
            query: query.to_owned(),
            language: value("SEARCH_DEFAULT_LANGUAGE").unwrap_or_else(|| "en".into()),
            locale: match locale {
                "fr" | "zh" => locale,
                _ => "en",
            }
            .to_owned(),
            timeout: Duration::from_secs(
                value("SEARCH_TIMEOUT")
                    .and_then(|s| s.parse().ok())
                    .filter(|n| *n > 0)
                    .unwrap_or(10),
            ),
        })
    }

    fn message(&self, key: &str) -> &'static str {
        MESSAGES[&self.locale][key]
            .as_str()
            .expect("localized search message")
    }

    pub(crate) async fn execute(&self) -> Value {
        self.outcome().await.unwrap_or_else(|error| error)
    }

    // Keep an empty result distinct from transport or engine failure.
    pub(crate) async fn outcome(&self) -> Result<Value, Value> {
        Err(Value::String(match self.fetch().await {
            Ok(Some(Ok(text))) => return Ok(Value::String(text)),
            Ok(Some(Err(message))) => message,
            Ok(None) => self.message("search_failed").into(),
            Err(e) if e.is_timeout() => self.message("search_timeout").into(),
            Err(e) if e.is_connect() => self.message("search_unavailable").into(),
            Err(_) => self.message("search_failed").into(),
        }))
    }

    async fn fetch(&self) -> Result<Option<Result<String, String>>, reqwest::Error> {
        let mut url = match url::Url::parse(&self.endpoint) {
            Ok(url) => url,
            Err(_) => return Ok(None),
        };
        url.query_pairs_mut()
            .append_pair("q", &self.query)
            .append_pair("format", "json")
            .append_pair("language", &self.language);
        let mut response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(self.timeout)
            .user_agent(USER_AGENT)
            .build()?
            .get(url)
            .send()
            .await?;
        if !response.status().is_success() {
            return Ok(Some(Err(
                self.message("search_http_failed")
                    .replace("${status}", response.status().as_str()),
            )));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.try_reserve(chunk.len()).is_err() {
                return Ok(None);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|value| self.format(&value)))
    }

    fn format(&self, data: &Value) -> Option<Result<String, String>> {
        let failures = match data.get("unresponsive_engines") {
            Some(entries) => entries.as_array()?.len(),
            None => 0,
        };
        let mut discarded = 0;
        let mut lines = Vec::new();
        let mut count = 0;
        for result in data["results"].as_array()? {
            let Some(url) = result["url"].as_str().filter(|url| !url.trim().is_empty()) else {
                discarded += 1;
                continue;
            };
            count += 1;
            lines.push(format!(
                "{count}. {}",
                result["title"].as_str().unwrap_or(url)
            ));
            lines.push(format!("   URL: {url}"));
            lines.push(format!(
                "   Source: {}",
                result["engine"].as_str().unwrap_or_default()
            ));
            if let Some(content) = result["content"].as_str().filter(|s| !s.is_empty()) {
                lines.push(format!(
                    "   {}",
                    self.message("summary").replace("${content}", content)
                ));
            }
            lines.push(String::new());
        }
        if failures > 0 || discarded > 0 {
            let warning = self
                .message(if count > 0 {
                    "search_partial"
                } else {
                    "search_degraded"
                })
                .replace("${engines}", &failures.to_string())
                .replace("${discarded}", &discarded.to_string());
            if count == 0 {
                return Some(Err(warning));
            }
            lines.insert(0, format!("{warning}\n"));
        }
        Some(Ok(if count == 0 {
            self.message("no_search_results").to_owned()
        } else {
            lines.join("\n")
        }))
    }
}

#[cfg(test)]
#[path = "../tests/native_capabilities/search/mod.rs"]
mod tests;
