//! An interactive Desktop grant is distinct from a public MCP bearer.
//! Both use the same account, discovery, policy and single-dispatch ledger.
use super::*;

pub(crate) struct Grant {
    account: Account,
    owner: [u8; 32],
}

impl Grant {
    pub(crate) fn binding(&self) -> ([u8; 32], i32, Option<i32>) {
        (self.owner, self.account.service, self.account.connection)
    }

    pub(crate) fn permits(&self, name: &str) -> bool {
        self.account.local(name).is_some_and(|local| {
            matches!(self.account.policy(&local, None), Some((_, false)))
        })
    }

    pub(crate) async fn discover(&self, pool: &sqlx::PgPool, name: &str) -> Vec<Discovery> {
        super::discover(pool, vec![self.account.clone()], false, Some(name)).await
    }

    pub(crate) async fn admit(
        &self, tx: &mut Tx<'_>, key: &Encryption, operation: Uuid, name: &str,
        args: Value, found: Vec<Discovery>,
    ) -> Result<Admission, sqlx::Error> {
        dispatch::admit_as(tx, key, dispatch::Principal::Chat(self.owner), operation,
            None, name, args, found, std::slice::from_ref(&self.account)).await
    }

    pub(crate) async fn finish(
        &self, ticket: super::dispatch::Ticket, tx: &mut Tx<'_>, key: &Encryption, reply: Value,
    ) -> Result<Option<Value>, sqlx::Error> {
        ticket.finish(tx, key, std::slice::from_ref(&self.account), reply).await
    }
}

pub(crate) async fn resolve(
    tx: &mut Tx<'_>, key: &Encryption, agent: i32, user: i32, room: Uuid, tab: Uuid,
    device: Option<(Uuid, &axum::http::HeaderMap)>,
) -> Result<Option<Grant>, sqlx::Error> {
    let Some((relay, digest, service, version, source, configured)) = sqlx::query_as::<_, (Uuid, String, i32, i32, Value, bool)>(
        "SELECT d.id,d.desktop_digest,s.id,a.authorization_version,s.mcp_config,
                EXISTS(SELECT FROM connections c WHERE c.agent_id=a.id AND c.service_id=s.id)
         FROM desktop_mcp_relays d
         JOIN services s ON s.id=d.service_id AND s.code='vnc'
         JOIN agents a ON a.id=$1 AND a.agent_driver='internal' AND a.deleted_at IS NULL
         WHERE ($2::uuid IS NULL OR d.id=$2) AND a.user_id=$3 AND s.can_disable
           AND s.mcp_config->>'type'='http' FOR SHARE OF s,a",
    ).bind(agent).bind(device.map(|(id, _)| id)).bind(user).fetch_optional(&mut **tx).await?
    else { return Ok(None) };
    if device.is_some_and(|(_, headers)| !super::super::desktop_mcp::verifies_device(headers, &digest)) {
        return Ok(None);
    }
    let account = if configured {
        // Existing account restrictions, including explicit revocation, still apply.
        let accounts = accounts(tx, agent, key, Kind::Tool).await?;
        let Some(account) = accounts.into_iter().find(|a| a.service == service && a.current())
        else { return Ok(None) };
        account
    } else {
        // The private grant supplies the relay directly. It never enters the
        // persistent agent catalogue or grants access to bearer clients.
        if !authorized(tx, agent).await? { return Ok(None) }
        let Some((url, headers, None)) = build_credentials(&source, key, |_| None)
        else { return Ok(None) };
        let mut protected = Vec::new();
        protect_headers(&headers, &mut protected);
        let identity = mount_identity(key, &source, &url, &headers);
        let policies = sqlx::query_as::<_, (String, capabilities::State)>(
            "SELECT function_name, coalesce(state, CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END)::text
             FROM service_function_state WHERE service_id=$1 AND capability_kind='tool' FOR SHARE",
        ).bind(service).fetch_all(&mut **tx).await?;
        let permissions = policies.into_iter().map(|(name, state)| (name, ("tool".into(), state))).collect();
        Account {
            presentation: None, kind: Kind::Tool, legacy_sse: false, grant: None,
            agent, manager: user, version, service, connection: None, code: "vnc".into(),
            url, headers, protected, permissions, identity,
        }
    };
    if !account.headers.contains_key("x-desktop-mcp-service")
        || account.url.as_str() != format!("http://127.0.0.1:8000/api/services/desktop-mcp/{relay}/mcp")
    {
        return Ok(None);
    }
    let owner = key.authenticate(b"galaris-private-chat-vnc/v1:",
        json!([tab,room,user,agent,relay,service,account.connection,account.version,
            account.identity,account.permissions]).to_string().as_bytes());
    let grant = Grant { account, owner };
    Ok(["vnc_open","vnc_screenshot","vnc_close"].iter().all(|n| grant.permits(n)).then_some(grant))
}
