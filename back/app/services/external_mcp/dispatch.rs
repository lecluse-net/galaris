//! Persist the dispatch fence before handing bytes to an external process.
//! The absence of an acknowledgement is never permission to repeat an effect.
use super::*;
pub(crate) enum Admission {
    Denied,
    Approval(Uuid, bool),
    Replay(Value),
    Dispatch(Ticket),
}
pub(crate) struct Ticket {
    request: Uuid,
    account: Account,
    client: http::Session,
    local: String,
    args: Value,
    proof: String,
    desktop_owner: Option<String>,
}
pub(crate) async fn admit(
    tx: &mut Tx<'_>,
    key: &Encryption,
    token: i32,
    operation: Uuid,
    resume: Option<Uuid>,
    name: &str,
    args: Value,
    discovery: Vec<Discovery>,
    accounts: &[Account],
) -> Result<Admission, sqlx::Error> {
    admit_as(tx, key, Principal::Bearer(token), operation, resume, name, args, discovery, accounts).await
}

#[derive(Clone, Copy)]
pub(super) enum Principal {
    Bearer(i32),
    Chat([u8; 32]),
}

pub(super) async fn admit_as(
    tx: &mut Tx<'_>, key: &Encryption, principal: Principal, operation: Uuid,
    resume: Option<Uuid>, name: &str, args: Value, mut discovery: Vec<Discovery>,
    accounts: &[Account],
) -> Result<Admission, sqlx::Error> {
    if operation.is_nil() || !args.is_object() || discovery.len() != 1 || !unique(accounts, name) {
        return Ok(Admission::Denied);
    }
    let Discovery {
        account,
        session,
        tools,
    } = discovery.remove(0);
    if !accounts.contains(&account)
        || (matches!(principal, Principal::Bearer(_)) && account.private_input(name))
    {
        return Ok(Admission::Denied);
    }
    let mut matches = tools
        .iter()
        .filter(|item| item[protocol::field(account.kind)] == name);
    let Some(identity) = matches.next() else {
        return Ok(Admission::Denied);
    };
    if matches.next().is_some() || !protocol::arguments(account.kind, identity, &args) {
        return Ok(Admission::Denied);
    }
    let Some(local) = account.local(name) else {
        return Ok(Admission::Denied);
    };
    let template = identity["uriTemplate"]
        .as_str()
        .and_then(|n| account.local(n));
    let Some((source, ask)) = account.policy(&local, template.as_deref()) else {
        return Ok(Admission::Denied);
    };
    let context = match principal {
        Principal::Bearer(token) => format!("principal:{token}"),
        Principal::Chat(owner) => {
            use sha2::{Digest, Sha256};
            format!("chat:{}", hex::encode(Sha256::digest(owner)))
        }
    };
    let id = approval::Identity::for_context(
        key,
        &account,
        &context,
        operation,
        identity,
        &args,
        source,
        if ask { "ask" } else { "enabled" },
    );
    // A remembered approval changed the live mode. A continuation must
    // still consume or replay the exact reviewed operation.
    let request = if ask || resume.is_some() {
        let Principal::Bearer(token) = principal else { return Ok(Admission::Denied) };
        use approval::Decision;
        match approval::reserve(
            tx, key, &account, token, operation, resume, &local, source, identity, &args, &id,
        )
        .await?
        {
            Decision::Dispatch(request) => request,
            Decision::Replay(data) => return Ok(Admission::Replay(data)),
            Decision::Pending(id) => return Ok(Admission::Approval(id, true)),
            Decision::Closed(id) => return Ok(Admission::Approval(id, false)),
            Decision::Invalid => return Ok(Admission::Denied),
        }
    } else {
        let request = Uuid::new_v4();
        let op = &id.operation;
        let fingerprint = &id.fingerprint;
        let configuration = &id.configuration;
        let claimed=sqlx::query_scalar::<_,Uuid>("INSERT INTO public.service_action_authorizations
        (id,operation_key,agent_id,approver_user_id,service_id,connection_id,source,capability_kind,capability_name,
        runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,status,policy_version,preview,
        dispatch_expected,dispatch_claimed_at,claimed_at,authority_checked_at,policy_name)
        VALUES ($1,$2,$3,$4,$5,$6,'mcp',$14,$7,'internal',$8,$9,$10,$11,'enabled','outcome_unknown',$12,$13,
        true,clock_timestamp(),clock_timestamp(),clock_timestamp(),$15)
        ON CONFLICT(operation_key) DO NOTHING RETURNING id")
        .bind(request).bind(&op).bind(account.agent).bind(account.manager).bind(account.service).bind(account.connection)
        .bind(&local).bind(&context).bind(&fingerprint).bind(&configuration).bind(source).bind(account.version).bind(name).bind(account.kind.as_str()).bind(template)
        .fetch_optional(&mut **tx).await?;
        if claimed.is_none() {
            let receipt=sqlx::query_scalar::<_,String>("SELECT encrypted_receipt FROM public.service_action_authorizations
            WHERE operation_key=$1 AND fingerprint=$2 AND configuration_fingerprint=$3 AND context_key=$4
            AND status='completed' AND encrypted_receipt IS NOT NULL AND source='mcp' AND mode='enabled' AND dispatch_expected")
            .bind(&op).bind(&fingerprint).bind(&configuration).bind(&context).fetch_optional(&mut **tx).await?;
            return Ok(receipt
                .as_deref()
                .and_then(|r| id.unpack(key, r))
                .map_or(Admission::Denied, Admission::Replay));
        }
        request
    };
    // Desktop MCP exchanges are short lived. Bind the longer VNC session to
    // this principal and current account without exposing either identifier.
    let desktop_owner = (account.kind == Kind::Tool
        && account.code == "vnc"
        && account.headers.contains_key("x-desktop-mcp-service")
        && super::super::management_read::desktop_url(&json!({"url":account.url.as_str()})))
        .then(|| match principal {
            Principal::Chat(owner) => hex::encode(owner),
            Principal::Bearer(token) => hex::encode(key.authenticate(
            b"galaris-desktop-vnc/v1:",
            json!([account.agent, token, account.connection, account.service,
                account.identity, account.version, account.permissions]).to_string().as_bytes(),
            )),
        });
    Ok(Admission::Dispatch(Ticket {
        desktop_owner,
        request,
        account,
        client: session,
        local,
        args,
        proof: id.proof,
    }))
}

impl Ticket {
    pub(crate) async fn send(&mut self) -> Option<Value> {
        self.client
            .invoke(&self.account, &self.local, &self.args, self.desktop_owner.as_deref())
            .await
    }
    pub(crate) async fn finish(
        self,
        tx: &mut Tx<'_>,
        key: &Encryption,
        accounts: &[Account],
        response: Value,
    ) -> Result<Option<Value>, sqlx::Error> {
        if !accounts.contains(&self.account)
            || !unique(accounts, &self.account.qualify(&self.local))
        {
            return Ok(None);
        }
        // Never archive desktop pixels or replay an old frame as a fresh observation.
        let saved = if self.desktop_owner.is_some() && self.local == "screenshot" {
            json!({"isError":true,"content":[{"type":"text","text":"Frame expired. Request a new screenshot."}]})
        } else {
            response.clone()
        };
        let receipt = key.encrypt(&json!({"proof":self.proof,"response":saved}).to_string());
        let recorded=sqlx::query("UPDATE public.service_action_authorizations SET status='completed',encrypted_receipt=$2,
            finished_at=clock_timestamp() WHERE id=$1 AND status='outcome_unknown' AND dispatch_expected
            AND dispatch_claimed_at IS NOT NULL AND encrypted_receipt IS NULL")
            .bind(self.request).bind(receipt).execute(&mut **tx).await?;
        Ok((recorded.rows_affected() == 1).then_some(response))
    }
}
