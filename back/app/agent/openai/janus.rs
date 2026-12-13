use super::*;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

static MENTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[@#]([\w][\w-]*)").unwrap());
struct Session {
    agent: i32,
    code: String,
    seen: Instant,
}
// Retain only the current selection. Each request resolves the selected
// identity against a fresh directory, even when its code has been reused.
type Sessions = HashMap<(i32, [u8; 32]), Session>;
static SESSIONS: LazyLock<Mutex<Sessions>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn mention(text: &str) -> Option<(&str, &str)> {
    let code = MENTION.captures(text)?.get(1)?;
    Some((code.as_str(), text[code.end()..].trim()))
}

fn find<'a>(rows: &'a [Agent], code: &str) -> Result<&'a Agent, Vec<&'a Agent>> {
    let needle = code.to_lowercase();
    for level in 0..3 {
        let matches = rows
            .iter()
            .filter(|a| {
                let code = a.code.to_lowercase();
                match level {
                    0 => code == needle,
                    1 => code.starts_with(&needle),
                    _ => code.contains(&needle),
                }
            })
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [] => {}
            [a] => return Ok(*a),
            _ => return Err(matches),
        }
    }
    Err(Vec::new())
}

fn directory_text(rows: &[Agent], fr: bool) -> String {
    let mut list = if fr {
        "Voici les agents disponibles :\n"
    } else {
        "Here are the available agents:\n"
    }
    .to_owned();
    for agent in rows {
        list.push_str(&format!("\n• **@{}** — {}", agent.code, agent.name));
        if let Some(title) = agent.title.as_ref().filter(|t| !t.is_empty()) {
            list.push_str(&format!(" *({title})*"));
        }
    }
    list.push_str(if fr{"\n\nSaisissez **@code** pour commencer une conversation, ou **@code votre message** pour l'envoyer directement."}else{"\n\nType **@code** to start a conversation, or **@code your message** to send directly."});
    list
}

fn control(text: &str) -> bool {
    [
        "I'm Janus, your guide",
        "Je suis Janus, ton guide",
        "Here are the available agents:",
        "Voici les agents disponibles :",
        "Who would you like to talk to?",
        "Avec qui souhaites-tu discuter ?",
        "Connected to **",
        "Connexion avec **",
        "Session reset.",
        "Session réinitialisée.",
        "Several agents match **",
        "Plusieurs agents correspondent à **",
        "No agent found matching **",
        "Aucun agent ne correspond à **",
    ]
    .iter()
    .any(|key| text.contains(key))
}

pub(super) fn select<'a>(
    rows: &'a [Agent],
    messages: &mut Vec<Message>,
    user: i32,
    conversation: &str,
    fr: bool,
) -> Result<&'a Agent, String> {
    let key = (user, Sha256::digest(conversation.as_bytes()).into());
    let last = messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .map(|m| m.text(" "))
        .unwrap_or_default();
    let reset = matches!(
        last.trim().to_ascii_lowercase().as_str(),
        "/reset" | "/restart"
    );
    let mut sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    sessions.retain(|_, s| s.seen.elapsed() < Duration::from_secs(3600));
    if reset {
        sessions.remove(&key);
    }
    let current = mention(&last);
    let agent = if let Some((code, _)) = current {
        match find(rows, code) {
            Ok(a) => Some(a),
            Err(options) if options.is_empty() => {
                let message = if fr {
                    format!("Aucun agent ne correspond à **@{code}**.")
                } else {
                    format!("No agent found matching **@{code}**.")
                };
                return Err(format!("{message}\n\n{}", directory_text(rows, fr)));
            }
            Err(options) => {
                let mut message = if fr {
                    format!("Plusieurs agents correspondent à **@{code}** ; merci de préciser :\n")
                } else {
                    format!("Several agents match **@{code}**; please be more specific:\n")
                };
                for a in options {
                    message.push_str(&format!("\n• @{} — {}", a.code, a.name));
                }
                return Err(message);
            }
        }
    } else if let Some(session) = sessions.get(&key) {
        if let Some(agent) = rows
            .iter()
            .find(|a| a.id == session.agent && a.code == session.code)
        {
            Some(agent)
        } else {
            let code = &session.code;
            let message = if fr {
                format!("L'agent @{code} n'existe plus.")
            } else {
                format!("Agent @{code} no longer exists.")
            };
            sessions.remove(&key);
            return Err(format!("{message}\n\n{}", directory_text(rows, fr)));
        }
    } else if reset {
        None
    } else {
        messages
            .iter()
            .rev()
            .filter(|m| m.role == "user")
            .take_while(|m| {
                !matches!(
                    m.text(" ").trim().to_ascii_lowercase().as_str(),
                    "/reset" | "/restart"
                )
            })
            .find_map(|m| mention(&m.text(" ")).map(|(code, _)| code.to_owned()))
            .and_then(|code| find(rows, &code).ok())
    };
    let Some(agent) = agent else {
        let welcome = if fr {
            "Bienvenue dans **Galaris** ! 👋\n\nJe suis Janus, ton guide parmi nos agents IA."
        } else {
            "Welcome to **Galaris**! 👋\n\nI'm Janus, your guide to our AI agents."
        };
        let message = match (reset, fr) {
            (true, true) => format!("Session réinitialisée. {welcome}"),
            (true, false) => format!("Session reset. {welcome}"),
            (false, true) => format!("{welcome}\n\nAvec qui souhaites-tu discuter ?"),
            (false, false) => format!("{welcome}\n\nWho would you like to talk to?"),
        };
        return Err(format!("{message}\n\n{}", directory_text(rows, fr)));
    };
    if sessions.len() >= 4096
        && !sessions.contains_key(&key)
        && let Some(oldest) = sessions
            .iter()
            .min_by_key(|(_, s)| s.seen)
            .map(|(key, _)| *key)
    {
        sessions.remove(&oldest);
    }
    sessions.insert(
        key,
        Session {
            agent: agent.id,
            code: agent.code.clone(),
            seen: Instant::now(),
        },
    );
    drop(sessions);
    if current.is_some_and(|(_, tail)| tail.is_empty()) {
        return Err(if fr {
            format!(
                "Connexion avec **{}** (@{}). Dites bonjour ! 👋",
                agent.name, agent.code
            )
        } else {
            format!(
                "Connected to **{}** (@{}). Say hi! 👋",
                agent.name, agent.code
            )
        });
    }
    // A cached selection may differ from the history supplied by the
    // client. Do not retain replies from a different conversation segment.
    let start = messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, m)| m.role == "user")
        .find_map(|(index, m)| {
            let text = m.text(" ");
            if matches!(
                text.trim().to_ascii_lowercase().as_str(),
                "/reset" | "/restart"
            ) {
                return Some(None);
            }
            mention(&text).map(|(code, _)| {
                find(rows, code)
                    .is_ok_and(|a| a.id == agent.id)
                    .then_some(index)
            })
        })
        .flatten()
        .or_else(|| messages.iter().rposition(|m| m.role == "user"))
        .ok_or_else(|| directory_text(rows, fr))?;
    messages.drain(..start);
    messages.retain_mut(|m| {
        let text = m.text(" ");
        if m.role == "assistant" && control(&text) {
            return false;
        }
        if m.role == "user"
            && let Some((code, tail)) = mention(&text)
        {
            if tail.is_empty() || !find(rows, code).is_ok_and(|a| a.id == agent.id) {
                return false;
            }
            m.content = json!(tail);
            m.name = None;
        }
        true
    });
    if messages.is_empty() {
        return Err(directory_text(rows, fr));
    }
    Ok(agent)
}

#[test]
fn janus_keeps_only_the_selected_agents_exchange() {
    let rows = ["alpha", "beta"]
        .into_iter()
        .enumerate()
        .map(|(index, code)| Agent {
            id: index as i32 + 1,
            code: code.into(),
            driver: "internal".into(),
            name: code.into(),
            title: None,
        })
        .collect::<Vec<_>>();
    let conversation = uuid::Uuid::new_v4().to_string();
    let check = |selector: &str, expected: &[&str]| {
        let mut history: Vec<Message> = serde_json::from_value(json!([
            {"role":"user","content":selector},
            {"role":"assistant","content":"Synthetic history"},
            {"role":"user","content":"Continue"}
        ]))
        .unwrap();
        assert_eq!(
            select(&rows, &mut history, 19, &conversation, false).map(|a| a.id),
            Ok(1)
        );
        assert_eq!(
            history.iter().map(|m| m.text(" ")).collect::<Vec<_>>(),
            expected
        );
    };
    check("@alpha Start", &["Start", "Synthetic history", "Continue"]);
    check("@beta Other", &["Continue"]);
    check("@alpha Start", &["Start", "Synthetic history", "Continue"]);
}
