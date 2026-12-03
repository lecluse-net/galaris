//! Personal Chat authorization for Messenger's persisted Choices.

use galaris_agent::dialogue::{human_scope_for_read, lock_human_dialogue_for_choice};
use galaris_database::{Error, PgConnection, Postgres, Settings, Transaction, query_scalar};
use galaris_i18n::{default_language, render_prompt, resolve_language, t};
use galaris_messenger::{
    standalone_choices::{self as choices, BinaryPrompt, OptionLabel, Snapshot, Stored},
    standalone_room_read::{native_chat_globally_enabled, native_owner},
    standalone_room_write::Target,
};
use serde_json::Value;

use crate::standalone_room_read::Caller;

pub enum Fault {
    RoomDenied,
    NotFound,
    Disabled,
    Unavailable,
    Unsupported,
    UnknownOption,
    Stale,
    Conflict,
}

pub struct BinaryBinding {
    pub run: String,
    pub attempt: String,
    pub room: String,
    pub user: i32,
    pub agent: i32,
}

fn binary_binding(choice: &Stored, room: &str, user: i32, agent: i32) -> Option<BinaryBinding> {
    if !choice.native_binary() || choice.metadata["assigned_user_id"].as_i64() != Some(user.into())
    {
        return None;
    }
    Some(BinaryBinding {
        run: durable_id(choice.metadata["run_id"].as_str()?)?,
        attempt: durable_id(choice.metadata["attempt_id"].as_str()?)?,
        room: room.to_owned(),
        user,
        agent,
    })
}

fn durable_id(value: &str) -> Option<String> {
    (value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
            }
        }))
    .then(|| value.to_owned())
}

fn body_allowed(choice: &Stored, codes: &[String]) -> bool {
    let decide = codes.iter().any(|code| code == "PERMISSION_DECIDE");
    match choice.kind.as_str() {
        "remembered_permission" | "tool_action_authorization" => decide,
        "mail_approval" => decide && codes.iter().any(|code| code == "MAIL_EDIT"),
        "process_human_activity"
        | "planner_clarification"
        | "goal_referrer_question"
        | "hermes_approval"
        | "topic_creation_approval" => true,
        _ => false,
    }
}

pub struct ReadChoice {
    choice: Stored,
    body_allowed: bool,
    pub binary: Option<BinaryBinding>,
    pub topic: Option<TopicBinding>,
}

impl ReadChoice {
    pub fn projection(self, owner_allows: bool) -> Snapshot {
        self.choice.public(
            owner_allows && (self.binary.is_some() || self.topic.is_some()),
            self.body_allowed,
        )
    }
}

pub async fn read(
    db: &mut PgConnection,
    caller: Caller<'_>,
    room: &str,
    id: &str,
) -> Result<Result<ReadChoice, Fault>, Error> {
    let Some(owner) = native_owner(db, caller.user, room).await? else {
        return Ok(Err(Fault::RoomDenied));
    };
    if human_scope_for_read(db, caller.user, caller.codes)
        .await?
        .binary_search(&owner.agent_id)
        .is_err()
    {
        return Ok(Err(Fault::RoomDenied));
    }
    let Some(choice) = choices::load(db, caller.user, room, id, false).await? else {
        return Ok(Err(Fault::NotFound));
    };
    let can_send = owner.available
        && caller.codes.iter().any(|code| code == "CHAT_SEND")
        && choice.snapshot.status == "PENDING"
        && native_chat_globally_enabled(db).await?;
    let binary = can_send
        .then(|| binary_binding(&choice, room, caller.user, owner.agent_id))
        .flatten();
    let topic = can_send
        .then(|| topic_binding(&choice, room, caller.user, owner.agent_id))
        .flatten();
    let body_allowed = body_allowed(&choice, caller.codes);
    Ok(Ok(ReadChoice {
        choice,
        body_allowed,
        binary,
        topic,
    }))
}

pub struct PendingAnswer {
    target: Target,
    choice: Stored,
    option: OptionLabel,
    pub binary: BinaryBinding,
    pub decision: bool,
}

pub struct TopicBinding {
    pub room: String,
    pub choice: String,
    pub user: i32,
    pub agent: i32,
}

fn topic_binding(choice: &Stored, room: &str, user: i32, agent: i32) -> Option<TopicBinding> {
    (choice.kind == choices::TOPIC_APPROVAL_KIND
        && !choice.snapshot.free_text
        && choice.metadata["subject_kind"] == "message")
        .then(|| TopicBinding {
            room: room.into(),
            choice: choice.snapshot.id.clone(),
            user,
            agent,
        })
}

pub struct TopicAnswer {
    target: Target,
    choice: Stored,
    option: OptionLabel,
    pub scope: TopicBinding,
}

pub struct ProcessPrompt<'a> {
    pub run: &'a str,
    pub attempt: &'a str,
    pub title: &'a str,
    pub prompt: &'a str,
    pub input: &'a Value,
}

/// Render the one durable Chat question in the recipient's current language.
pub async fn stage_process_prompt(
    tx: &mut Transaction<'_, Postgres>,
    target: &Target,
    source: ProcessPrompt<'_>,
) -> Result<String, Error> {
    let preferred: Option<String> = query_scalar("SELECT language FROM public.users WHERE id=$1")
        .bind(target.requester)
        .fetch_one(&mut **tx)
        .await?;
    let configured: Option<Option<String>> =
        query_scalar("SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE'")
            .fetch_optional(&mut **tx)
            .await?;
    let default = default_language(configured.flatten().as_deref());
    let language = resolve_language(preferred.as_deref(), None, default);
    let yes = t("process.human.yes", language, default);
    let no = t("process.human.no", language, default);
    choices::stage_binary_prompt(
        tx,
        target,
        BinaryPrompt {
            run: source.run,
            attempt: source.attempt,
            title: source.title,
            body: source.prompt,
            language: language.code(),
            yes,
            no,
            input: source.input,
        },
        |reference| {
            let choose = t("messenger_interactions.choose", language, default);
            let reference = render_prompt(
                t("messenger_interactions.reference", language, default),
                &[],
                &[("reference", Some(reference))],
            );
            format!(
                "**{}**\n\n{}\n\n{}\n1. {}\n2. {}\n\n{}",
                source.title.trim(),
                source.prompt.trim(),
                choose,
                yes,
                no,
                reference
            )
        },
    )
    .await
}

pub enum Preparation {
    Replay(Snapshot),
    Pending(PendingAnswer),
    AnswerTopic(TopicAnswer),
}

/// Caller must hold CHAT_SEND and the selected role's AGENT_MANAGE_ALL
/// if present. No receipt is staged until Process accepts this exact choice.
pub async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    caller: Caller<'_>,
    room: &str,
    id: &str,
    option_id: &str,
) -> Result<Result<Preparation, Fault>, Error> {
    let Some(target) = choices::lock_private_target(tx, caller.user, room).await? else {
        return Ok(Err(Fault::RoomDenied));
    };
    let global = caller.codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
    if !lock_human_dialogue_for_choice(tx, target.agent, caller.user, global).await? {
        return Ok(Err(Fault::RoomDenied));
    }
    if !native_chat_globally_enabled(tx).await? {
        return Ok(Err(Fault::Disabled));
    }
    if !target.active {
        return Ok(Err(Fault::Unavailable));
    }
    let Some(choice) = choices::load(tx, caller.user, room, id, true).await? else {
        return Ok(Err(Fault::NotFound));
    };
    if choice.kind == choices::TOPIC_APPROVAL_KIND {
        return prepare_topic_answer(tx, target, choice, option_id).await;
    }
    let Some(binary) = binary_binding(&choice, room, caller.user, target.agent) else {
        return Ok(Err(Fault::Unsupported));
    };
    let Some(option) = choice
        .snapshot
        .options
        .iter()
        .find(|option| option.id == option_id)
        .cloned()
    else {
        return Ok(Err(Fault::UnknownOption));
    };
    let decision = match option.id.as_str() {
        "true" => true,
        "false" => false,
        _ => return Ok(Err(Fault::Unsupported)),
    };
    if choice.snapshot.status == "RESOLVED" {
        return if choice.snapshot.selected_option_id.as_deref() == Some(option_id)
            && choices::answer_receipt(tx, &target, &choice, option_id).await?
        {
            Ok(Ok(Preparation::Replay(choice.public(false, true))))
        } else {
            Ok(Err(Fault::Conflict))
        };
    }
    if choice.snapshot.status != "PENDING" {
        return Ok(Err(Fault::Stale));
    }
    Ok(Ok(Preparation::Pending(PendingAnswer {
        target,
        choice,
        option,
        binary,
        decision,
    })))
}

async fn prepare_topic_answer(
    tx: &mut Transaction<'_, Postgres>,
    target: Target,
    choice: Stored,
    option_id: &str,
) -> Result<Result<Preparation, Fault>, Error> {
    let Some(scope) = topic_binding(&choice, &target.room, target.requester, target.agent) else {
        return Ok(Err(Fault::Unsupported));
    };
    let Some(option) = choice
        .snapshot
        .options
        .iter()
        .find(|option| option.id == option_id)
        .cloned()
    else {
        return Ok(Err(Fault::UnknownOption));
    };
    match choice.snapshot.status.as_str() {
        "PENDING" if !matches!(option_id, "create" | "reject") => {
            return Ok(Err(Fault::Unsupported));
        }
        "PENDING" => {}
        "RESOLVED" | "PROCESSING" => {
            if !matches!(option_id, "create" | "reject")
                || choice.snapshot.selected_option_id.as_deref() != Some(option_id)
                || !choices::answer_receipt(tx, &target, &choice, option_id).await?
            {
                return Ok(Err(Fault::Conflict));
            }
        }
        _ => return Ok(Err(Fault::Stale)),
    }
    Ok(Ok(Preparation::AnswerTopic(TopicAnswer {
        target,
        choice,
        option,
        scope,
    })))
}

impl TopicAnswer {
    pub fn needs_creation(&self) -> bool {
        self.option.id == "create"
            && (self.choice.snapshot.status == "PENDING"
                || (self.choice.snapshot.status == "PROCESSING" && self.choice.processing_expired))
    }

    /// Dream proved this is its exact proposal. Any needed creation was
    /// staged by the Topic owner in this transaction before finalization.
    pub async fn publish_after_owner_proven(
        self,
        tx: &mut Transaction<'_, Postgres>,
        settings: &Settings,
    ) -> Result<Snapshot, Error> {
        match self.choice.snapshot.status.as_str() {
            "RESOLVED" => return Ok(self.choice.public(false, true)),
            "PROCESSING" if self.choice.processing_expired => {
                choices::reconcile_topic_answer(tx, &self.target, &self.choice, &self.option.id)
                    .await?
            }
            "PROCESSING" => return Ok(self.choice.public(false, true)),
            "PENDING" => {
                publish_answer(tx, settings, &self.target, &self.choice, &self.option).await?
            }
            _ => return Err(Error::Protocol("invalid Topic answer state".into())),
        }
        read_answer(tx, &self.target, &self.choice).await
    }
}

impl PendingAnswer {
    pub async fn publish_after_owner_applied(
        self,
        tx: &mut Transaction<'_, Postgres>,
        settings: &Settings,
    ) -> Result<Snapshot, Error> {
        publish_answer(tx, settings, &self.target, &self.choice, &self.option).await?;
        read_answer(tx, &self.target, &self.choice).await
    }
}

async fn publish_answer(
    tx: &mut Transaction<'_, Postgres>,
    settings: &Settings,
    target: &Target,
    choice: &Stored,
    option: &OptionLabel,
) -> Result<(), Error> {
    let configured: Option<Option<String>> =
        query_scalar("SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE'")
            .fetch_optional(&mut **tx)
            .await?;
    let default = default_language(configured.flatten().as_deref());
    let language = resolve_language(choice.metadata["language"].as_str(), None, default);
    let text = render_prompt(
        t("messenger_interactions.answer", language, default),
        &[],
        &[
            ("title", Some(&choice.snapshot.title)),
            ("reference", Some(&choice.snapshot.reference)),
            ("answer", Some(&option.label)),
        ],
    );
    choices::finish_answer(tx, settings, target, choice, option, &text).await
}

async fn read_answer(
    tx: &mut Transaction<'_, Postgres>,
    target: &Target,
    choice: &Stored,
) -> Result<Snapshot, Error> {
    let saved = choices::load(
        tx,
        target.requester,
        &target.room,
        &choice.snapshot.id,
        false,
    )
    .await?
    .ok_or_else(|| Error::Protocol("Committed Choice could not be projected".into()))?;
    Ok(saved.public(false, true))
}
