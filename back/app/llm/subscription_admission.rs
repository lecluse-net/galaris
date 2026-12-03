//! Evaluate personal subscription authority under the locked provider configuration.

use std::collections::BTreeSet;

use galaris_database::{Postgres, Row, Transaction, query, query_scalar};
use serde::Deserialize;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, galaris_database::Error>;

#[derive(Default, Deserialize)]
pub(crate) struct SubscriptionAuthority {
    pub requester_user_id: Option<i32>,
    pub messenger_origin: bool,
    pub source_id: Option<String>,
}

#[derive(Default)]
struct Evidence {
    mail: bool,
    messenger: bool,
    users: BTreeSet<i32>,
    messenger_users: BTreeSet<i32>,
}

impl Evidence {
    fn add(&mut self, user: Option<i32>) {
        self.users.extend(user);
    }

    fn messenger(&mut self, user: Option<i32>) {
        self.messenger = true;
        self.add(user);
        self.messenger_users.extend(user);
    }

    async fn message(&mut self, tx: &mut Tx<'_>, id: &str) -> Result<()> {
        let row = query(
            "SELECT direction = 'inbound' AND platform = 'mail' AS mail,
                    CASE WHEN deleted_at IS NULL AND direction = 'inbound'
                         THEN requester_user_id END AS requester
             FROM public.messenger_messages WHERE id = $1::text::uuid",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(row) = row {
            self.mail |= row.try_get::<Option<bool>, _>("mail")?.unwrap_or_default();
            self.messenger(row.try_get("requester")?);
        } else {
            self.messenger(None);
        }
        Ok(())
    }

    async fn round(&mut self, tx: &mut Tx<'_>, id: &str) -> Result<()> {
        let requester = query_scalar(
            "SELECT requester_user_id FROM public.conversation_rounds WHERE id = $1::text::uuid",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .flatten();
        self.messenger(requester);
        Ok(())
    }

    async fn task(&mut self, tx: &mut Tx<'_>, id: &str) -> Result<()> {
        let mut pending = vec![(id.to_owned(), true)];
        let mut visited = BTreeSet::new();
        // Keep the existing depth-first ordering and its per-root bound. A
        // deleted ancestor can deny Mail work but can never confer authority.
        while let Some((id, include_requester)) = pending.pop() {
            if visited.len() == 100 {
                break;
            }
            if !visited.insert((id.clone(), include_requester)) {
                continue;
            }
            let row = query(
                "SELECT t.parent_id::text AS parent, t.source_task_id::text AS source,
                        t.deleted_at IS NULL AS live, t.requester_user_id, t.created_by,
                        (t.messenger_connection_id IS NOT NULL OR t.messenger_message_id IS NOT NULL) AS has_messenger,
                        t.messenger_message_id IS NOT NULL AS has_message,
                        m.direction = 'inbound' AND m.platform = 'mail' AS mail,
                        CASE WHEN m.deleted_at IS NULL AND m.direction = 'inbound'
                             THEN m.requester_user_id END AS message_requester,
                        l.round_id IS NOT NULL AS has_round, r.requester_user_id AS round_requester
                 FROM public.tasks t
                 LEFT JOIN public.messenger_messages m ON m.id = t.messenger_message_id
                 LEFT JOIN public.conversation_task_links l ON l.task_id = t.id
                 LEFT JOIN public.conversation_rounds r ON r.id = l.round_id
                 WHERE t.id = $1::text::uuid",
            )
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?;
            let Some(row) = row else { continue };
            let include_requester = include_requester && row.try_get::<bool, _>("live")?;
            self.mail |= row.try_get::<Option<bool>, _>("mail")?.unwrap_or_default();
            if include_requester {
                let requester: Option<i32> = row.try_get("requester_user_id")?;
                self.add(requester.or(row.try_get("created_by")?));
                if row.try_get::<bool, _>("has_message")? {
                    self.messenger(row.try_get("message_requester")?);
                }
                if row.try_get::<bool, _>("has_messenger")? {
                    self.messenger(requester);
                }
                if row.try_get::<bool, _>("has_round")? {
                    self.messenger(row.try_get("round_requester")?);
                }
            }
            for column in ["parent", "source"] {
                if let Some(upstream) = row.try_get::<Option<String>, _>(column)? {
                    pending.push((upstream, include_requester));
                }
            }
        }
        Ok(())
    }

    async fn process(&mut self, tx: &mut Tx<'_>, id: &str) -> Result<()> {
        let row = query(
            "SELECT created_by, task_id::text AS task FROM public.process_runs
             WHERE id = $1::text::uuid AND deleted_at IS NULL",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(row) = row {
            self.add(row.try_get("created_by")?);
            if let Some(task) = row.try_get::<Option<&str>, _>("task")? {
                self.task(tx, task).await?;
            }
        }
        Ok(())
    }
}

pub(crate) struct Subscription<'a> {
    pub acknowledged: bool,
    pub owner: Option<i32>,
    pub authenticated_user: Option<i32>,
    pub authority: &'a SubscriptionAuthority,
    pub source_kind: Option<&'a str>,
    pub task: Option<&'a str>,
    pub round: Option<&'a str>,
    pub process: Option<&'a str>,
}

impl Subscription<'_> {
    /// A denial is an existing localized error key. No subscription use or
    /// attribution is derived from the request body's requester field.
    pub(crate) async fn denial(&self, tx: &mut Tx<'_>) -> Result<Option<&'static str>> {
        let mut evidence = Evidence::default();
        if self.authority.messenger_origin {
            evidence.messenger(self.authority.requester_user_id);
        } else {
            evidence.add(self.authority.requester_user_id);
        }
        if let Some(id) = self.authority.source_id.as_deref() {
            match self.source_kind {
                Some("task" | "task_outcome" | "task_skill_learning") => {
                    evidence.task(tx, id).await?
                }
                Some("message") => evidence.message(tx, id).await?,
                Some("conversation_round") => evidence.round(tx, id).await?,
                Some("process_projection") => evidence.process(tx, id).await?,
                _ => {}
            }
        }
        if let Some(id) = self.task {
            evidence.task(tx, id).await?;
        }
        if let Some(id) = self.round {
            evidence.round(tx, id).await?;
        }
        if let Some(id) = self.process {
            evidence.process(tx, id).await?;
        }
        if evidence.mail {
            return Ok(Some("subscription_mail_background"));
        }
        if !self.acknowledged {
            return Ok(Some("subscription_confirmation_required"));
        }
        let Some(owner) = self.owner else {
            return Ok(Some("subscription_owner_required"));
        };
        let active = query_scalar::<_, bool>("SELECT is_active FROM public.users WHERE id = $1")
            .bind(owner)
            .fetch_optional(&mut **tx)
            .await?;
        if active != Some(true) {
            return Ok(Some("subscription_owner_invalid"));
        }
        evidence.add(self.authenticated_user);
        if evidence.messenger && evidence.messenger_users.is_empty() {
            return Ok(Some("subscription_messenger_unlinked"));
        }
        if evidence.messenger && evidence.messenger_users != BTreeSet::from([owner]) {
            return Ok(Some("subscription_user_mismatch"));
        }
        if evidence.users == BTreeSet::from([owner]) {
            return Ok(None);
        }
        if !evidence.users.is_empty() {
            return Ok(Some("subscription_user_mismatch"));
        }
        let active = query_scalar::<_, i32>("SELECT id FROM public.users WHERE is_active LIMIT 2")
            .fetch_all(&mut **tx)
            .await?;
        Ok((active != [owner]).then_some("subscription_requester_unknown"))
    }
}
