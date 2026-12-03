//! Candidate parameter writer, staged behind the standalone native HTTP server.

use std::{cmp::Ordering, collections::BTreeMap, sync::OnceLock};

use galaris_database::{Error, PgConnection, Postgres, Row, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::{ParamListItem, ParamReadError, ParameterEncryption, catalogue, prompt_digest};

pub const CHANGE_CHANNEL: &str = "galaris_params_changed";

#[derive(Deserialize)]
struct MutationCatalogue {
    write_privileges: Vec<String>,
    params: BTreeMap<String, Rule>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Plain,
    Choice,
    Boolean,
    Integer,
    Float,
    LogfireToken,
    WebPushSubject,
}

#[derive(Deserialize)]
struct Rule {
    kind: Kind,
    #[serde(default)]
    empty_uses_default: bool,
    default: Option<String>,
    #[serde(default)]
    choices: Vec<String>,
    ge: Option<f64>,
    gt: Option<f64>,
    le: Option<f64>,
    lt: Option<f64>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    allow_inf_nan: Option<bool>,
}

fn mutation_catalogue() -> Result<&'static MutationCatalogue, ParamReadError> {
    static RESULT: OnceLock<Result<MutationCatalogue, ()>> = OnceLock::new();
    RESULT.get_or_init(|| serde_json::from_str(include_str!("native_mutation_catalog.json")).map_err(|_| ()))
        .as_ref()
        .map_err(|_| ParamReadError::InvalidCatalogue)
}

pub(super) fn validate_persisted_preference(name: &str, value: Option<&str>) -> Result<(), &'static str> {
    let catalogue = mutation_catalogue().map_err(|_| "The packaged preference catalogue is invalid")?;
    let rule = catalogue.params.get(name).ok_or("The preference is not declared")?;
    rule.normalize(value).map(|_| ())
}

pub fn write_privilege_codes() -> Result<&'static [String], ParamReadError> {
    Ok(&mutation_catalogue()?.write_privileges)
}

const TASK_PLAN_LEAVES: &str = "TASK_PLAN_MAX_LEAVES";
const TASK_PLAN_DEPTH: &str = "TASK_PLAN_MAX_DEPTH";

/// Interpret an explicitly frozen PLAN admission limit through the same
/// declaration as the live setting, including its supported range.
pub fn task_plan_leaf_limit(raw: Option<&str>) -> Result<usize, Error> {
    task_plan_limit(TASK_PLAN_LEAVES, raw)
}

pub fn task_plan_depth_limit(raw: Option<&str>) -> Result<usize, Error> {
    task_plan_limit(TASK_PLAN_DEPTH, raw)
}

fn task_plan_limit(name: &str, raw: Option<&str>) -> Result<usize, Error> {
    let invalid = || Error::Protocol(format!("invalid Task PLAN limit {name}"));
    let rule = mutation_catalogue().map_err(|_| invalid())?.params
        .get(name).ok_or_else(invalid)?;
    let raw = raw.or(rule.default.as_deref()).ok_or_else(invalid)?;
    rule.normalize(Some(raw)).map_err(|_| invalid())?.and_then(|value| value.parse().ok()).ok_or_else(invalid)
}

/// Hold an explicitly configured limit until the caller commits its admission.
/// A missing setting uses the existing catalogue default.
pub async fn live_task_plan_leaf_limit(tx: &mut Transaction<'_, Postgres>) -> Result<usize, Error> {
    live_task_plan_limit(tx, TASK_PLAN_LEAVES).await
}

pub async fn live_task_plan_depth_limit(tx: &mut Transaction<'_, Postgres>) -> Result<usize, Error> {
    live_task_plan_limit(tx, TASK_PLAN_DEPTH).await
}

async fn live_task_plan_limit(tx: &mut Transaction<'_, Postgres>, name: &str) -> Result<usize, Error> {
    let raw = query_scalar::<_, Option<String>>("SELECT value FROM public.params WHERE name=$1 FOR SHARE")
        .bind(name).fetch_optional(&mut **tx).await?.flatten();
    task_plan_limit(name, raw.as_deref())
}

#[derive(Clone, Copy)]
pub enum PromptAction {
    KeepCustom,
    UseDefault,
}

pub struct ParamUpdate {
    pub value: Option<String>,
    pub clear_secret: bool,
    pub prompt_action: Option<PromptAction>,
}

#[derive(Serialize)]
pub struct ParamUpdateResponse {
    status: &'static str,
    #[serde(flatten)]
    item: ParamListItem,
}

pub enum Outcome {
    Saved(ParamUpdateResponse),
    NotFound,
    Forbidden,
    GoalSettings,
    Invalid(&'static str),
    NotPorted,
}

pub fn parse_bool(input: &str) -> Option<bool> {
    match input.to_ascii_lowercase().as_str() {
        "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
        "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
        _ => None,
    }
}

fn python_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

// RuntimeSettings checks an urllib.parse authority, not a dereferenceable
// endpoint. Keep the saved spelling, and never resolve DNS or contact it.
fn contact_host(authority: &str) -> Option<(&str, &str)> {
    if authority.chars().any(|ch| !ch.is_ascii()
        && std::iter::once(ch).nfkc().any(|value| "/?#@:".contains(value)))
    {
        return None;
    }
    let (credentials, host_and_port) = authority.rsplit_once('@').unwrap_or(("", authority));
    let host = if let Some(bracketed) = host_and_port.strip_prefix('[') {
        let (host, tail) = bracketed.split_once(']')?;
        if !(tail.is_empty() || tail.starts_with(':')) {
            return None;
        }
        if let Some(future) = host.strip_prefix('v') {
            let (version, address) = future.split_once('.')?;
            if version.is_empty() || address.is_empty() || !version.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
        } else {
            let (ip, zone) = host.split_once('%').unwrap_or((host, ""));
            if host.contains('%') && (zone.is_empty() || zone.contains('%')) {
                return None;
            }
            ip.parse::<std::net::Ipv6Addr>().ok()?;
        }
        host
    } else {
        if host_and_port.contains(['[', ']']) {
            return None;
        }
        // The VAPID declaration checks hostname but does not access .port.
        host_and_port.split_once(':').map_or(host_and_port, |(host, _)| host)
    };
    Some((credentials, host))
}

fn web_push_subject(input: &str) -> Option<&str> {
    let value = input.trim_matches(python_space);
    if value.chars().any(|ch| python_space(ch) || ch < ' ') {
        return None;
    }
    let (scheme, address) = value.split_once(':')?;
    let (address, fragment) = address.split_once('#').unwrap_or((address, ""));
    let (address, query) = address.split_once('?').unwrap_or((address, ""));
    let (authority, path) = if let Some(rest) = address.strip_prefix("//") {
        let end = rest.find('/').unwrap_or(rest.len());
        (Some(contact_host(&rest[..end])?), &rest[end..])
    } else {
        (None, address)
    };
    let valid = if scheme.eq_ignore_ascii_case("mailto") {
        query.is_empty() && fragment.is_empty() &&
            path.split_once('@').is_some_and(|(local, domain)| !local.is_empty() && !domain.is_empty() && !domain.contains('@'))
    } else if scheme.eq_ignore_ascii_case("https") {
        authority.is_some_and(|(credentials, host)| matches!(credentials, "" | ":") && !host.is_empty())
    } else {
        false
    };
    valid.then_some(value)
}

pub(super) fn integer(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let (negative, raw) = if let Some(value) = raw.strip_prefix('-') {
        (true, value)
    } else {
        (false, raw.strip_prefix('+').unwrap_or(raw))
    };
    let whole = match raw.split_once('.') {
        Some((whole, fraction)) if !fraction.is_empty() && fraction.bytes().all(|byte| byte == b'0') => whole,
        Some(_) => return None,
        None => raw,
    };
    if !whole.split('_').all(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())) {
        return None;
    }
    let digits = whole.replace('_', "");
    let canonical = digits.trim_start_matches('0');
    if canonical.len() > 4300 {
        return None;
    }
    Some(match (negative, canonical) {
        (_, "") => "0".into(),
        (true, _) => format!("-{canonical}"),
        (false, _) => canonical.to_owned(),
    })
}

fn float_value(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    // Pydantic removes single interior underscores even beside a decimal
    // point or exponent sign, unlike Python's float() constructor.
    if raw.starts_with('_') || raw.ends_with('_') || raw.contains("__") {
        return None;
    }
    raw.replace('_', "").parse().ok()
}

fn float_text(value: f64) -> String {
    if value.is_nan() {
        return "nan".into();
    }
    let debug = format!("{value:?}");
    let Some((mantissa, exponent)) = debug.split_once('e') else { return debug };
    let exponent: i32 = exponent.parse().expect("finite float exponent");
    format!("{mantissa}e{exponent:+03}")
}

impl Rule {
    fn within_numeric_bounds(&self, value: f64) -> bool {
        self.allow_inf_nan != Some(false) || value.is_finite()
    }

    fn within_ordered_bounds(&self, mut compare: impl FnMut(f64) -> Option<Ordering>) -> bool {
        self.ge.is_none_or(|bound| matches!(compare(bound), Some(Ordering::Equal | Ordering::Greater)))
            && self.gt.is_none_or(|bound| compare(bound) == Some(Ordering::Greater))
            && self.le.is_none_or(|bound| matches!(compare(bound), Some(Ordering::Equal | Ordering::Less)))
            && self.lt.is_none_or(|bound| compare(bound) == Some(Ordering::Less))
    }

    fn normalize(&self, raw: Option<&str>) -> Result<Option<String>, &'static str> {
        if self.empty_uses_default && raw.is_none_or(|value| value.trim_matches(python_space).is_empty()) {
            return Ok(None);
        }
        let Some(value) = raw else { return Ok(self.default.clone()) };
        let normalized = match self.kind {
            Kind::Plain => {
                let count = value.chars().count();
                if self.min_length.is_some_and(|minimum| count < minimum)
                    || self.max_length.is_some_and(|maximum| count > maximum)
                {
                    return Err("The parameter text length is outside its allowed range");
                }
                value.to_owned()
            }
            Kind::Choice => {
                if !self.choices.iter().any(|choice| choice == value) {
                    return Err("Select a declared parameter choice");
                }
                value.to_owned()
            }
            Kind::Boolean => parse_bool(value).ok_or("Input should be a valid boolean")?.to_string(),
            Kind::Integer => {
                let canonical = integer(value).ok_or("Input should be a valid integer")?;
                if !self.within_ordered_bounds(|bound| {
                    // Bound values in the declarations are small integral constants;
                    // avoid rounding a submitted integer before comparing.
                    let bound = bound as i128;
                    Some(canonical.parse::<i128>().map(|number| number.cmp(&bound))
                        .unwrap_or(if canonical.starts_with('-') { Ordering::Less } else { Ordering::Greater }))
                }) {
                    return Err("The parameter integer is outside its allowed range");
                }
                canonical
            }
            Kind::Float => {
                let parsed = float_value(value).ok_or("Input should be a valid number")?;
                if !self.within_numeric_bounds(parsed)
                    || !self.within_ordered_bounds(|bound| parsed.partial_cmp(&bound))
                {
                    return Err("The parameter number is outside its allowed range");
                }
                float_text(parsed)
            }
            Kind::LogfireToken => {
                let value = value.trim_matches(python_space);
                if value.chars().any(|character| python_space(character) || character < ' ') {
                    return Err("The Logfire token must not contain whitespace or control characters");
                }
                value.to_owned()
            }
            Kind::WebPushSubject => web_push_subject(value)
                .ok_or("Use a mailto: contact address or an HTTPS contact URL")?
                .to_owned(),
        };
        Ok(Some(normalized))
    }
}

/// Lock an existing public name before the HTTP caller reauthenticates. No
/// parameter contents are fetched until its exact mutation privilege is known.
pub struct LockedParameter<'a> {
    transaction: Transaction<'a, Postgres>,
    name: String,
    exists: bool,
}

impl<'a> LockedParameter<'a> {
    pub async fn acquire(
        mut transaction: Transaction<'a, Postgres>, name: String,
    ) -> Result<Self, ParamReadError> {
        query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED READ WRITE")
            .execute(&mut *transaction).await?;
        let exists = if catalogue()?.parameters.contains_key(&name) {
            query_scalar::<_, String>("SELECT name FROM public.params WHERE name = $1 FOR UPDATE")
                .bind(&name).fetch_optional(&mut *transaction).await?.is_some()
        } else {
            false
        };
        Ok(Self { transaction, name, exists })
    }

    pub fn connection(&mut self) -> &mut PgConnection {
        &mut self.transaction
    }

    /// The caller authenticated this identity in the transaction after acquiring
    /// the row. This method checks the exact live domain grant before changing values.
    pub async fn apply(
        mut self, user_id: i32, role_id: Option<i32>, input: ParamUpdate,
        encryption: &ParameterEncryption,
    ) -> Result<Outcome, ParamReadError> {
        let Self { ref mut transaction, name, exists } = self;
        if !exists {
            return Ok(Outcome::NotFound);
        }
        let catalog = catalogue()?;
        let declaration = catalog.parameters.get(&name).ok_or(ParamReadError::InvalidCatalogue)?;
        let [_, edit] = catalog.domains.get(&declaration.domain).ok_or(ParamReadError::InvalidCatalogue)?;
        if !galaris_authorize::role_privileges::lock_effective_privilege(transaction, user_id, role_id, edit)
            .await?
        {
            return Ok(Outcome::Forbidden);
        }
        if name == "goal.runtime.settings" {
            return Ok(Outcome::GoalSettings);
        }
        if input.prompt_action.is_some() && !declaration.prompt {
            return Ok(Outcome::Invalid("prompt_action is only valid for prompt parameters"));
        }
        let old = query("SELECT value FROM public.params WHERE name = $1")
            .bind(&name).fetch_one(&mut **transaction).await?;
        let old: Option<String> = old.try_get("value")?;
        if declaration.secret && input.value.is_none() && !input.clear_secret {
            let item = declaration.project(name, old, None, encryption)?;
            return Ok(Outcome::Saved(ParamUpdateResponse { status: "success", item }));
        }
        let Some(rule) = mutation_catalogue()?.params.get(&name) else { return Ok(Outcome::NotPorted) };
        let requested = match input.prompt_action {
            Some(PromptAction::UseDefault) => None,
            Some(PromptAction::KeepCustom) => old.as_deref(),
            None if input.clear_secret => None,
            None => input.value.as_deref(),
        };
        let mut saved = match rule.normalize(requested) {
            Ok(value) => value,
            Err(error) => return Ok(Outcome::Invalid(error)),
        };
        if saved.as_deref().is_some_and(|value| value.contains('\0')) {
            return Ok(Outcome::Invalid("The parameter cannot contain NUL characters"));
        }
        if declaration.prompt && saved.as_deref() == declaration.default_for(&name) {
            saved = None;
        }
        let digest = declaration.prompt.then(|| prompt_digest(&name, declaration.default_for(&name).unwrap_or_default()));
        let stored = saved.map(|value| {
            if declaration.secret && !value.is_empty() { encryption.0.encrypt(value.as_bytes()) } else { value }
        });
        query("UPDATE public.params SET value = $2, default_digest = CASE WHEN $3::TEXT IS NULL THEN default_digest ELSE $3 END WHERE name = $1")
            .bind(&name).bind(&stored).bind(&digest).execute(&mut **transaction).await?;
        // PostgreSQL delivers this only after a successful commit. Never include a
        // secret, prompt value or user-provided data in the reload signal.
        query("SELECT pg_notify($1, $2)")
            .bind(CHANGE_CHANNEL).bind(&name).execute(&mut **transaction).await?;
        let item = declaration.project(name, stored, digest.as_deref(), encryption)?;
        self.transaction.commit().await?;
        Ok(Outcome::Saved(ParamUpdateResponse { status: "success", item }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutation_catalogue_accepts_defaults_bounds_and_exact_legacy_scalar_format() {
        let policy = &mutation_catalogue().unwrap().params;
        let value = |name: &str, input| policy[name].normalize(input);
        assert_eq!(value("HTTP_RATE_LIMIT_PER_MINUTE", None).unwrap().as_deref(), Some("1000"));
        assert_eq!(value("HTTP_RATE_LIMIT_PER_MINUTE", Some("+01_2.000")).unwrap().as_deref(), Some("12"));
        assert!(value("HTTP_RATE_LIMIT_PER_MINUTE", Some("0")).is_err());
        assert_eq!(value("TASK_ROOT_RESERVE_COST", Some("1e-8")).unwrap().as_deref(), Some("1e-08"));
        assert_eq!(value("TASK_ROOT_RESERVE_COST", Some("1e_+2")).unwrap().as_deref(), Some("100.0"));
        assert!(value("TASK_ROOT_RESERVE_COST", Some("inf")).is_err());
        assert!(value("TASK_ROOT_RESERVE_COST", Some("0")).is_err());
        assert_eq!(value("MEMORY_RECALL_LEXICAL_WEIGHT", Some("0.375")).unwrap().as_deref(), Some("0.375"));
        assert!(value("MEMORY_RECALL_LEXICAL_WEIGHT", Some("1.1")).is_err());
        assert_eq!(value("DEFAULT_LANGUAGE", Some("fr")).unwrap().as_deref(), Some("fr"));
        assert!(value("DEFAULT_LANGUAGE", Some("FR")).is_err());
        assert_eq!(value("ALLOW_USER_REGISTRATION", Some("OFF")).unwrap().as_deref(), Some("false"));
        assert!(value("ALLOW_USER_REGISTRATION", Some(" off ")).is_err());
        assert_eq!(value("ai.topic-continuity-system-prompt", Some(" \n\t")).unwrap(), None);
        assert!(!policy.contains_key("PLATFORM_SMTP_FROM"));
    }

    #[test]
    fn web_push_contact_preserves_the_activity_contact_contract() {
        let policy = &mutation_catalogue().unwrap().params["WEB_PUSH_VAPID_SUBJECT"];
        assert_eq!(policy.normalize(None).unwrap().as_deref(), Some("mailto:admin@localhost"));
        for value in [
            "mailto:contact@example.test", "MAILTO:ops+public@example.test",
            "HTTPS://example.test/contact?topic=push#support", "https://[2001:db8::1]/support",
        ] {
            assert_eq!(policy.normalize(Some(&format!("  {value}  "))).unwrap().as_deref(), Some(value));
        }
        for value in [
            "", "http://example.test", "https:///no-host", "https://user:pass@example.test",
            "https://[broken]/contact", "mailto:@example.test", "mailto:a@", "mailto:a@b@c",
            "mailto:a@b?subject=wrong", "mailto:a@b#fragment", "mailto:a\n@b",
            "https://example.test／wrong",
        ] {
            assert_eq!(policy.normalize(Some(value)), Err("Use a mailto: contact address or an HTTPS contact URL"));
        }
    }
}
