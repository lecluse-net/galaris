//! Contact's offline possible-number comparison. Parsing conventions and the
//! metadata are pinned to phonenumberslite 9.0.42, not carrier validation or
//! short-code lookup. See the adjoining license for the embedded source data.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    sync::{LazyLock, OnceLock},
};

use regex::Regex;
use serde::Deserialize;

use super::keys::{KeyError, PhoneValidator};

pub(super) struct NativePhone;

impl PhoneValidator for NativePhone {
    fn possible_international_phone(
        &self,
        value: &str,
        region: Option<&str>,
    ) -> Result<String, KeyError> {
        normalize(value, region).ok_or(KeyError::Invalid)
    }
}

#[derive(Deserialize)]
struct Metadata {
    viable: String,
    extension: String,
    global_context: String,
    domain_context: String,
    digits: Vec<(u32, u32, u8)>,
    regions: BTreeMap<String, Region>,
    main: BTreeMap<u16, String>,
}

#[derive(Deserialize)]
struct Region {
    code: u16,
    idd: Option<String>,
    trunk: Option<String>,
    rewrite: Option<String>,
    general: Option<String>,
    possible: Vec<i8>,
    local: Vec<i8>,
    #[serde(skip)]
    rules: OnceLock<RegionalRules>,
}

struct RegionalRules {
    idd: Option<Regex>,
    trunk: Option<Regex>,
    general: Option<Regex>,
}

#[derive(PartialEq, Eq)]
enum Length {
    Possible,
    LocalOnly,
    TooShort,
    TooLong,
    Gap,
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid embedded telephone comparison expression")
}

static DATA: LazyLock<Metadata> = LazyLock::new(|| {
    serde_json::from_str(include_str!("phone-metadata.json"))
        .expect("embedded phonenumbers 9.0.42 metadata")
});

static START: LazyLock<Regex> = LazyLock::new(|| re(r"[+＋\d]"));
static TRAILING: LazyLock<Regex> = LazyLock::new(|| re(r"(?:_|[^#\p{L}\p{N}_])+\z"));
static SECOND_NUMBER: LazyLock<Regex> = LazyLock::new(|| re(r"[\\/] *x"));

fn python_phone_case(pattern: &str) -> String {
    // Python re.IGNORECASE includes Turkish dotted/dotless I in ASCII
    // ranges and literals. Unicode simple folding alone does not.
    pattern
        .replace(
            "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
            "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyzİı",
        )
        .replace("|int|", "|[iİı]nt|")
}

static VIABLE: LazyLock<Regex> =
    LazyLock::new(|| re(&format!(r"\A(?i:{})\z", python_phone_case(&DATA.viable))));
static EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"(?i:{})\z",
        python_phone_case(DATA.extension.trim_end_matches('$'))
    ))
});
static GLOBAL_CONTEXT: LazyLock<Regex> = LazyLock::new(|| re(&DATA.global_context));
static DOMAIN_CONTEXT: LazyLock<Regex> = LazyLock::new(|| re(&DATA.domain_context));

impl Region {
    fn rules(&self) -> &RegionalRules {
        self.rules.get_or_init(|| {
            let prefix = |pattern: &str| re(&format!(r"\A(?:{pattern})"));
            RegionalRules {
                idd: self.idd.as_deref().map(prefix),
                trunk: self.trunk.as_deref().map(prefix),
                general: self
                    .general
                    .as_deref()
                    .map(|pattern| re(&format!(r"\A(?:{pattern})\z"))),
            }
        })
    }

    fn length(&self, digits: &str) -> Length {
        let length = digits.len().min(i8::MAX as usize) as i8;
        if self.local.contains(&length) {
            Length::LocalOnly
        } else if self.possible.contains(&length) {
            Length::Possible
        } else if self
            .possible
            .first()
            .is_none_or(|minimum| length < *minimum)
        {
            Length::TooShort
        } else if self
            .possible
            .last()
            .is_some_and(|maximum| length > *maximum)
        {
            Length::TooLong
        } else {
            Length::Gap
        }
    }

    fn matches(&self, digits: &str) -> bool {
        self.rules()
            .general
            .as_ref()
            .is_some_and(|rule| rule.is_match(digits))
    }

    fn strip_trunk<'a>(&self, national: &'a str) -> Cow<'a, str> {
        let Some(captures) = self
            .rules()
            .trunk
            .as_ref()
            .and_then(|rule| rule.captures(national))
        else {
            return Cow::Borrowed(national);
        };
        let suffix = &national[captures.get(0).expect("a prefix matched").end()..];
        let candidate = match &self.rewrite {
            Some(rule) if captures.len() > 1 && captures.get(captures.len() - 1).is_some() => {
                let mut value = String::new();
                captures.expand(rule, &mut value);
                value.push_str(suffix);
                Cow::Owned(value)
            }
            _ => Cow::Borrowed(suffix),
        };
        if self.matches(national) && !self.matches(&candidate) {
            Cow::Borrowed(national)
        } else {
            candidate
        }
    }
}

fn main_region(code: u16) -> Option<&'static Region> {
    DATA.main
        .get(&code)
        .and_then(|region| DATA.regions.get(region))
}

fn initial_number(raw: &str) -> Option<String> {
    let mut value = if let Some((before, after)) = raw.split_once(";phone-context=") {
        let context = after.split(';').next().unwrap_or_default();
        if !GLOBAL_CONTEXT.is_match(context) && !DOMAIN_CONTEXT.is_match(context) {
            return None;
        }
        let prefix = if context.starts_with('+') {
            context
        } else {
            ""
        };
        let number = match raw.find("tel:") {
            Some(start) => before.get(start + 4..).unwrap_or_default(),
            None => before,
        };
        format!("{prefix}{number}")
    } else {
        let start = START.find(raw)?.start();
        let mut candidate = &raw[start..];
        if let Some(tail) = TRAILING.find(candidate) {
            candidate = &candidate[..tail.start()];
        }
        if let Some(extra) = SECOND_NUMBER.find(candidate) {
            candidate = &candidate[..extra.start()];
        }
        candidate.to_owned()
    };
    if let Some(marker) = value.find(";isub=").filter(|position| *position > 0) {
        value.truncate(marker);
    }
    Some(value)
}

fn extension(value: &str) -> (&str, Option<&str>) {
    let Some(captures) = EXTENSION.captures(value) else {
        return (value, None);
    };
    let base = &value[..captures.get(0).expect("an extension matched").start()];
    if !VIABLE.is_match(base) {
        return (value, None);
    }
    (
        base,
        captures.iter().skip(1).flatten().next().map(|m| m.as_str()),
    )
}

fn digit(ch: char) -> Option<char> {
    let cp = u32::from(ch);
    let last = DATA
        .digits
        .partition_point(|&(start, _, _)| cp >= start)
        .checked_sub(1)?;
    let (start, end, value) = DATA.digits[last];
    (cp < end).then(|| char::from(b'0' + value + (cp - start) as u8))
}

fn digits(value: &str) -> String {
    let vanity = value
        .chars()
        .filter(char::is_ascii_alphabetic)
        .take(3)
        .count()
        == 3;
    value
        .chars()
        .filter_map(|ch| {
            if !vanity {
                return digit(ch);
            }
            let mut uppercase = ch.to_uppercase();
            let ch = uppercase.next()?;
            if uppercase.next().is_some() {
                return None;
            }
            Some(match ch {
                'A'..='C' => '2',
                'D'..='F' => '3',
                'G'..='I' => '4',
                'J'..='L' => '5',
                'M'..='O' => '6',
                'P'..='S' => '7',
                'T'..='V' => '8',
                'W'..='Z' => '9',
                '0'..='9' => ch,
                _ => return None,
            })
        })
        .collect()
}

fn plus(ch: char) -> bool {
    matches!(ch, '+' | '＋')
}

#[derive(Debug, PartialEq, Eq)]
enum ExtractError {
    InvalidCode,
    TooShort,
}

fn calling_code(digits: &str) -> Result<(u16, &str), ExtractError> {
    if digits.len() <= 2 {
        return Err(ExtractError::TooShort);
    }
    if !digits.starts_with('0') {
        for width in 1..=3 {
            let code = digits[..width].parse().expect("normalized ASCII digits");
            if DATA.main.contains_key(&code) {
                return Ok((code, &digits[width..]));
            }
        }
    }
    Err(ExtractError::InvalidCode)
}

fn parse_without_plus<'a>(
    national: &'a str,
    local: &Region,
) -> Result<(u16, Cow<'a, str>, bool), ExtractError> {
    if let Some(prefix) = local
        .rules()
        .idd
        .as_ref()
        .and_then(|rule| rule.find(national))
    {
        let rest = &national[prefix.end()..];
        if !rest.starts_with('0') {
            let (code, rest) = calling_code(rest)?;
            return Ok((code, Cow::Borrowed(rest), true));
        }
    }
    if let Some(without_code) = national.strip_prefix(&local.code.to_string()) {
        let potential = local.strip_trunk(without_code);
        if (!local.matches(national) && local.matches(&potential))
            || local.length(national) == Length::TooLong
        {
            return Ok((local.code, potential, true));
        }
    }
    Ok((local.code, Cow::Borrowed(national), false))
}

pub(super) fn normalize(raw: &str, region: Option<&str>) -> Option<String> {
    if raw.chars().count() > 250 {
        return None;
    }
    let value = initial_number(raw)?;
    if !VIABLE.is_match(&value) {
        return None;
    }
    let (base, ext) = extension(&value);
    let local = region
        .filter(|r| r.len() == 2)
        .and_then(|r| DATA.regions.get(r));
    let explicit_plus = base.starts_with(plus);
    let number = digits(base.trim_start_matches(plus));
    let (code, mut national, extracted) = if explicit_plus {
        match calling_code(&number) {
            Ok((code, national)) => (code, Cow::Borrowed(national), true),
            Err(ExtractError::InvalidCode) => {
                let result = parse_without_plus(&number, local?).ok()?;
                if !result.2 {
                    return None;
                }
                result
            }
            Err(ExtractError::TooShort) => return None,
        }
    } else {
        parse_without_plus(&number, local?).ok()?
    };
    let main = main_region(code)?;
    // When parsing an explicit country code, national-prefix rules use the
    // main region, unless it is the requested region. For shared calling
    // codes, is_possible_number always uses the main region's lengths.
    let parse_region = if extracted { main } else { local? };
    if national.len() < 2 {
        return None;
    }
    let candidate = parse_region.strip_trunk(&national);
    if matches!(
        parse_region.length(&candidate),
        Length::Possible | Length::TooLong
    ) {
        national = Cow::Owned(candidate.into_owned());
    }
    if !(2..=17).contains(&national.len())
        || !matches!(main.length(&national), Length::Possible | Length::LocalOnly)
    {
        return None;
    }
    let mut out = format!("+{code}{national}");
    if let Some(ext) = ext {
        out.push_str(";ext=");
        out.push_str(ext);
    }
    Some(out)
}

#[cfg(test)]
mod tests;

pub(super) fn country<'a>(phone:&str, default:Option<&'a str>) -> Option<&'a str> {
    let digits = phone.strip_prefix('+')?.split(';').next()?;
    let (code,_) = calling_code(digits).ok()?;
    if let Some(region)=default && DATA.regions.get(region).is_some_and(|r| r.code==code) {
        return Some(region);
    }
    DATA.main.get(&code).map(String::as_str)
}
