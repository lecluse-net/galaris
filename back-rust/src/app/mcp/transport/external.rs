use super::*;
use crate::{app::services::external_mcp as remote, core::params::crypto::Encryption};
use uuid::Uuid;
#[derive(serde::Serialize, serde::Deserialize)]
struct Continuation {
    operation: Uuid,
    request: Uuid,
    agent: i32,
    token: i32,
    name: String,
}

pub(super) struct Exchange<'a> {
    pub templates: bool,
    pub kind: remote::Kind,
    pub principal: &'a Principal,
    pub headers: &'a HeaderMap,
    pub state: &'a AppState,
    pub code: &'a str,
    pub key: &'a Encryption,
}

impl Exchange<'_> {
    async fn fresh(
        &self,
        reserve: bool,
    ) -> Result<(Transaction<'static, Postgres>, Vec<remote::Account>), ApiError> {
        let (fresh, mut tx) = authenticate(self.state, self.headers, self.code, reserve).await?;
        if fresh.agent_id != self.principal.agent_id
            || fresh.token_id != self.principal.token_id
            || !fresh.internal_driver
        {
            return Err(ApiError::unauthenticated(self.headers));
        }
        if reserve {
            crate::app::services::team_directory::approval::lock_approval_owner(
                &mut tx,
                fresh.agent_id,
            )
            .await
            .map_err(|_| ApiError::internal())?;
        }
        let accounts = remote::accounts(&mut tx, fresh.agent_id, self.key, self.kind).await?;
        Ok((
            tx,
            accounts
                .into_iter()
                .filter(remote::Account::current)
                .collect(),
        ))
    }

    async fn discover(
        &self,
        mut accounts: Vec<remote::Account>,
        name: Option<&str>,
    ) -> Result<Vec<remote::Discovery>, ApiError> {
        if remote::refresh(&self.state.pool, self.key, &accounts, name).await {
            let (tx, current) = self.fresh(false).await?;
            tx.commit().await?;
            accounts = current;
        }
        Ok(remote::discover(&self.state.pool, accounts, self.templates, name).await)
    }

    pub(super) async fn list(
        &self,
        mut tx: Transaction<'static, Postgres>,
    ) -> Result<Value, ApiError> {
        let accounts =
            remote::accounts(&mut tx, self.principal.agent_id, self.key, self.kind).await?;
        let (mut tx, external) = if !accounts.is_empty() {
            tx.commit().await?;
            let discovered = self.discover(accounts, None).await?;
            let (fresh, accounts) = self.fresh(false).await?;
            (fresh, remote::definitions(&discovered, &accounts))
        } else {
            (tx, vec![])
        };
        if self.kind != remote::Kind::Tool {
            tx.commit().await?;
            return Ok(if self.templates {
                json!({"resourceTemplates":external})
            } else if self.kind == remote::Kind::Resource {
                json!({"resources":external})
            } else {
                json!({"prompts":external})
            });
        }
        let mut tools = tools::list(&mut tx, self.principal, Some(self.key)).await?;
        tools.extend(
            external
                .into_iter()
                .filter(|item| item["name"].as_str().is_some_and(|n| !tools::reserved(n))),
        );
        tx.commit().await?;
        Ok(json!({"tools":tools}))
    }

    pub(super) async fn inventory(
        &self,
        mut tx: Transaction<'static, Postgres>,
        params: &Value,
        authority: (i32, i32),
    ) -> Result<Value, ApiError> {
        let accounts = remote::accounts(
            &mut tx,
            self.principal.agent_id,
            self.key,
            remote::Kind::Tool,
        )
        .await?;
        tx.commit().await?;
        let discovered = self.discover(accounts, None).await?;
        let (mut current, accounts) = self.fresh(false).await?;
        if tools::inventory::admit(&mut current, self.principal).await? != Some(authority) {
            return Ok(tools::tool_error("Tool not available for this agent"));
        }
        let external: Vec<_> = remote::definitions(&discovered, &accounts)
            .into_iter()
            .filter_map(|item| {
                let name = item["name"]
                    .as_str()
                    .filter(|name| !tools::reserved(name))?;
                Some((remote::bound_account(&accounts, name)?, item))
            })
            .collect();
        let reply =
            tools::inventory::present(&mut current, self.principal, params, Some(self.key), &external)
                .await?;
        current.commit().await?;
        Ok(reply)
    }

    pub(super) async fn invoke(
        &self,
        mut tx: Transaction<'static, Postgres>,
        name: &str,
        params: &Value,
    ) -> Result<Value, ApiError> {
        let denied = || tools::tool_error("Tool not available for this agent");
        let accounts =
            remote::accounts(&mut tx, self.principal.agent_id, self.key, self.kind).await?;
        if !remote::unique(&accounts, name) {
            return Ok(denied());
        }
        let meta = &params["_meta"];
        let mut resume = None;
        let mut operation = meta["galaris.execution/v1"]["operation_id"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok());
        if operation.is_none() && meta.get("galaris.execution/v1").is_some() {
            return Ok(denied());
        }
        if let Some(auth) = meta.get("galaris.authorization/v1") {
            let Some(saved) = auth["continuation"]
                .as_str()
                .and_then(|s| self.key.decrypt(s).ok())
                .and_then(|raw| serde_json::from_str::<Continuation>(&raw).ok())
            else {
                return Ok(denied());
            };
            if saved.name != name
                || saved.agent != self.principal.agent_id
                || saved.token != self.principal.token_id
                || operation.is_some_and(|op| op != saved.operation)
                || auth
                    .get("request_id")
                    .is_some_and(|id| *id != json!(saved.request))
            {
                return Ok(denied());
            }
            operation = Some(saved.operation);
            resume = Some(saved.request);
        }
        let operation = operation.unwrap_or_else(Uuid::new_v4);
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        tx.commit().await?;
        let discovered = self.discover(accounts, Some(name)).await?;
        let (mut tx, accounts) = self.fresh(true).await?;
        let admission = remote::admit(
            &mut tx,
            self.key,
            self.principal.token_id,
            operation,
            resume,
            name,
            args,
            discovered,
            &accounts,
        )
        .await?;
        tx.commit().await?;
        let mut ticket = match admission {
            remote::Admission::Approval(request, pending) => {
                let continuation =
                    if pending {
                        let data = Continuation {
                            request,
                            operation,
                            name: name.to_string(),
                            token: self.principal.token_id,
                            agent: self.principal.agent_id,
                        };
                        Some(self.key.encrypt(
                            &serde_json::to_string(&data).map_err(|_| ApiError::internal())?,
                        ))
                    } else {
                        None
                    };
                return Ok(tools::control(request, continuation));
            }
            remote::Admission::Denied => return Ok(denied()),
            remote::Admission::Replay(data) => return Ok(data),
            remote::Admission::Dispatch(ticket) => ticket,
        };
        let Some(reply) = ticket.send().await else {
            return Ok(tools::tool_error("External outcome unknown. Do not retry."));
        };
        let (mut tx, accounts) = self.fresh(false).await?;
        let result = ticket.finish(&mut tx, self.key, &accounts, reply).await?;
        tx.commit().await?;
        Ok(result.unwrap_or_else(denied))
    }
}
