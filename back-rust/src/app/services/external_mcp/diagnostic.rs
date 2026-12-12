//! Post-approval upstream inventory. Only a saved, active account or a
//! human-prepared candidate can supply the endpoint. Never invoke a tool.
use super::*;
use crate::app::services::{
    native_capabilities::ServiceChange as Op, service_reads::account_version,
};
const DENIED: InferenceError = InferenceError::Forbidden;
pub(crate) struct Prepared {
    source: Source,
    snapshot: Value,
    offset: usize,
    limit: usize,
    connection: bool,
}
enum Source {
    Account(Account),
    Candidate {
        config: Value,
        target: preview::Target,
    },
}

impl Prepared {
    pub(crate) async fn resolve(
        tx: &mut Tx<'_>,
        key: &Encryption,
        caller: i32,
        op: Op,
        args: &Value,
    ) -> Result<Self, InferenceError> {
        let connection = op == Op::TestAccount;
        if !connection && op != Op::TestService {
            return Err(DENIED);
        }
        if (connection && args["agent_id"] != caller)
            || !args["account_email"].is_null()
            || !args["candidate"].is_null()
        {
            return Err(DENIED);
        }
        let offset = args["offset"].as_i64().unwrap_or(0);
        let limit = args["limit"].as_i64().unwrap_or(50);
        if offset < 0 || !(1..=500).contains(&limit) {
            return Err(DENIED);
        }
        if let Some(reference) = args["candidate_reference"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            if connection || !args["service_code"].is_null() {
                return Err(DENIED);
            }
            let candidate =
                crate::app::services::mcp_preview::candidates::lookup(reference, caller, key)
                    .ok_or(DENIED)?;
            let config = &candidate.definition["mcp_config"];
            if config["url"]
                .as_str()
                .is_none_or(|url| url.contains("${connection:"))
            {
                return Err(DENIED);
            }
            let target =
                preview::prepare(config, &Value::Null, &candidate.params, key).ok_or(DENIED)?;
            let identity = key.authenticate(
                b"galaris-service-candidate-diagnostic-v1",
                reference.as_bytes(),
            );
            let snapshot = json!({"eligible":true,"code":candidate.definition["code"],"identity":identity,"agent":caller});
            let config = json!({"type":config["type"],"auth":{"type":config["auth"]["type"]}});
            return Ok(Self {
                source: Source::Candidate { config, target },
                snapshot,
                offset: offset as usize,
                limit: limit as usize,
                connection: false,
            });
        }
        let code = args["service_code"]
            .as_str()
            .filter(|s| valid(s))
            .ok_or(DENIED)?;
        let account = accounts(tx, caller, key, Kind::Tool)
            .await
            .map_err(|_| InferenceError::Storage)?
            .into_iter()
            .find(|a| a.code == code)
            .ok_or(DENIED)?;
        // A dynamic origin or credential could make a Service-level test observe
        // private account data. Only unauthenticated, constant endpoints qualify.
        let raw: String =
            sqlx::query_scalar("SELECT mcp_config->>'url' FROM public.services WHERE id=$1")
                .bind(account.service)
                .fetch_one(&mut **tx)
                .await
                .map_err(|_| InferenceError::Storage)?;
        if account.grant.is_some()
            || !account.headers.is_empty()
            || account.url.query().is_some()
            || raw.contains("${")
            || reqwest::Url::parse(&raw).ok().as_ref() != Some(&account.url)
        {
            return Err(DENIED);
        }
        let stamp = account_version(tx, account.service, account.connection, key).await?;
        let snapshot = json!({"eligible":true,"code":code,"version":stamp,"identity":account.identity,"connection":account.connection,
 "manager":account.manager,"policy_version":account.version});
        Ok(Self {
            source: Source::Account(account),
            snapshot,
            offset: offset as usize,
            limit: limit as usize,
            connection,
        })
    }
    pub(crate) fn snapshot(&self) -> Value {
        self.snapshot.clone()
    }
    pub(crate) async fn execute(self, pool: &sqlx::PgPool) -> Value {
        let account = match self.source {
            Source::Account(account) => account,
            Source::Candidate { config, target } => {
                let mut diagnostic = crate::app::services::mcp_preview::run(
                    pool,
                    &HeaderMap::new(),
                    &config,
                    Some(target),
                )
                .await;
                let tools = diagnostic["tools"].take();
                let all = tools.as_array().map(Vec::as_slice).unwrap_or_default();
                diagnostic["total"] = json!(all.len());
                diagnostic["limit"] = json!(self.limit);
                diagnostic["offset"] = json!(self.offset);
                diagnostic["tools"] = Value::Array(
                    all.iter()
                        .skip(self.offset)
                        .take(self.limit)
                        .cloned()
                        .collect(),
                );
                return json!({"success":true,"source":{"candidate":true},"service_code":self.snapshot["code"],"diagnostic":diagnostic});
            }
        };
        let mut source = json!({"service_code":account.code,"candidate":false});
        if self.connection {
            source["agent_id"] = json!(account.agent)
        }
        let mut report = json!({"success":true,"service_code":account.code,"source":source});
        if self.connection {
            report["agent_id"] = json!(account.agent)
        }
        let item = discover(pool, vec![account], false, None).await.pop();
        let success = item.is_some();
        let all = item.map(|d| d.tools).unwrap_or_default();
        let tools=all.iter().skip(self.offset).take(self.limit).filter_map(|tool|{
      let name=tool["name"].as_str().filter(|s|valid(s))?;
      Some(json!({"name":name,"description":tool["description"].as_str().unwrap_or_default().chars().take(512).collect::<String>()}))
   }).collect::<Vec<_>>();
        report["diagnostic"] = json!({"success":success,"tools":tools,"total":all.len(),"limit":self.limit,"offset":self.offset});
        report
    }
}
