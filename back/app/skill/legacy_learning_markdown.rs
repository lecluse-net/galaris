//! Byte compatibility with the historical PyYAML SafeDumper for Skill metadata.
//! Unproven YAML representations stop the action; they never authorize contraction.

#[path = "legacy_learning_archive.rs"]
mod archive;
pub(super) use archive::same_unordered_archive;

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, VecDeque},
    rc::Rc,
    sync::LazyLock,
};

use base64::{
    Engine as _, alphabet,
    engine::{DecodePaddingMode, general_purpose},
};
use granit_parser::{Event, Options, Parser, ScalarStyle, options};
use regex::Regex;

use crate::learning_transfer_files::MAX_MARKDOWN_BYTES;

const UNSUPPORTED: &str = "Unproven historical Skill YAML representation; legacy sources preserved";
const INVALID: &str = "Invalid historical Skill Markdown; legacy sources preserved";
const MAX_YAML_BYTES: usize = 64_000;
const MAX_MAPPING_STEPS: usize = 16_384;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Bool,
    Null,
    Int,
    Float,
    Timestamp,
    Binary,
    Merge,
    ValueKey,
    Unsupported,
}

static INT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^[+-]?(?:0b[01_]+|0[0-7_]+|0|[1-9][0-9_]*|0x[0-9a-fA-F_]+|[1-9][0-9_]*(?::[0-5]?[0-9])+)$",
).expect("constant YAML integer pattern")
});
static FLOAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^(?:[-+]?[0-9][0-9_]*\.[0-9_]*(?:[eE][-+][0-9]+)?|\.[0-9][0-9_]*(?:[eE][-+][0-9]+)?|[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*|[-+]?\.(?:inf|Inf|INF)|\.(?:nan|NaN|NAN))$",
).expect("constant YAML float pattern")
});
static DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^(?:[0-9]{4}-[0-9]{2}-[0-9]{2}|[0-9]{4}-[0-9]{1,2}-[0-9]{1,2}(?:[Tt]|[ \t]+)[0-9]{1,2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]*)?(?:[ \t]*(?:Z|[-+][0-9]{1,2}(?::[0-9]{2})?))?)$",
).expect("constant YAML timestamp pattern")
});
static TIMESTAMP_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^([0-9]{4})-([0-9]{1,2})-([0-9]{1,2})(?:(?:[Tt]|[ \t]+)([0-9]{1,2}):([0-9]{2}):([0-9]{2})(?:\.([0-9]*))?(?:[ \t]*(Z|([+-])([0-9]{1,2})(?::([0-9]{2}))?))?)?$",
    ).expect("constant YAML timestamp constructor pattern")
});

fn implicit(value: &str) -> Kind {
    if matches!(
        value,
        "yes"
            | "Yes"
            | "YES"
            | "no"
            | "No"
            | "NO"
            | "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
            | "on"
            | "On"
            | "ON"
            | "off"
            | "Off"
            | "OFF"
    ) {
        Kind::Bool
    } else if matches!(value, "" | "~" | "null" | "Null" | "NULL") {
        Kind::Null
    } else if FLOAT.is_match(value) {
        Kind::Float
    } else if INT.is_match(value) {
        Kind::Int
    } else if value == "<<" {
        Kind::Merge
    } else if value == "=" {
        Kind::ValueKey
    } else if DATE.is_match(value) {
        Kind::Timestamp
    } else if matches!(value, "!" | "&" | "*") {
        Kind::Unsupported
    } else {
        Kind::Text
    }
}

#[derive(Clone)]
enum Node {
    Text(Rc<str>),
    Atom { yaml: String, truthy: bool },
    Timestamp(String),
    Binary(Rc<str>),
    Map(Vec<(ScalarKey, Node)>),
    Set(Vec<ScalarKey>),
    List(Vec<Node>),
    Reference(usize),
    Merge,
    ValueKey(Rc<str>),
    // Unknown constructions never authorize a native archive publication.
    Opaque,
}

impl Node {
    fn truthy(&self) -> bool {
        match self {
            Self::Text(value) => !value.trim_matches(python_whitespace).is_empty(),
            Self::Atom { truthy, .. } => *truthy,
            Self::Timestamp(_) => true,
            Self::Binary(value) => !value.is_empty(),
            Self::Map(entries) => !entries.is_empty(),
            Self::Set(entries) => !entries.is_empty(),
            Self::List(entries) => !entries.is_empty(),
            Self::Reference(_) | Self::Merge | Self::ValueKey(_) | Self::Opaque => false,
        }
    }
}

type Anchors = BTreeMap<usize, Node>;

#[derive(Clone)]
enum MapKey {
    Scalar(ScalarKey),
    Merge,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum KeyIdentity {
    Text(Rc<str>), Integer(i128), Numeric(String), Null, Timestamp(String),
}

#[derive(Clone)]
struct ScalarKey {
    identity: KeyIdentity,
    spelling: Node,
}

impl ScalarKey {
    fn new(node: &Node) -> Result<Self, &'static str> {
        let (identity, spelling) = match node {
            Node::Text(value) | Node::ValueKey(value) => (KeyIdentity::Text(value.clone()), Node::Text(value.clone())),
            Node::Atom { yaml, .. } => {
                let identity = match yaml.as_str() {
                    "true" => KeyIdentity::Integer(1),
                    "false" => KeyIdentity::Integer(0),
                    "null" => KeyIdentity::Null,
                    value => {
                        if let Ok(value) = value.parse::<i128>() {
                            KeyIdentity::Integer(value)
                        } else if let Ok(value) = value.parse::<f64>()
                            && value >= i128::MIN as f64 && value < i128::MAX as f64
                            && value == value.trunc()
                        {
                            // SafeLoader puts booleans, integers and exactly
                            // integral floats in the same Python key space.
                            KeyIdentity::Integer(value as i128)
                        } else {
                            KeyIdentity::Numeric(value.to_owned())
                        }
                    }
                };
                (identity, node.clone())
            }
            Node::Timestamp(value) => (KeyIdentity::Timestamp(value.clone()), node.clone()),
            _ => return Err(UNSUPPORTED),
        };
        Ok(Self { identity, spelling })
    }

    fn text(&self) -> Option<&str> {
        match &self.spelling { Node::Text(value) => Some(value), _ => None }
    }
}

type RawEntries = Vec<(MapKey, Node)>;

struct DecodeState {
    strict: bool,
    anchors: Anchors,
    raw_maps: BTreeMap<usize, RawEntries>,
    next_identity: usize,
    inherited_steps: usize,
    materialized_steps: usize,
}

fn resolve<'a>(node: &'a Node, anchors: &'a Anchors) -> Result<&'a Node, &'static str> {
    match node {
        Node::Reference(id) => anchors.get(id).ok_or(INVALID),
        value => Ok(value),
    }
}

fn bind_anchor(mut id: usize, value: Node, state: &mut DecodeState) -> Node {
    // Merge copies values by Python object identity, including children
    // without an explicit source anchor. Give them stable graph identities.
    if id == 0 && matches!(value, Node::Map(_) | Node::Set(_) | Node::List(_) | Node::Timestamp(_)) {
        id = state.next_identity;
        state.next_identity -= 1;
    }
    if id == 0 {
        return value;
    }
    state.anchors.insert(id, value);
    Node::Reference(id)
}

fn as_integer(source: &str) -> Option<i128> {
    let compact = source.replace('_', "");
    let unsigned = compact.trim_start_matches(['-', '+']);
    let value = if let Some(binary) = unsigned.strip_prefix("0b") {
        i128::from_str_radix(binary, 2).ok()?
    } else if let Some(hex) = unsigned.strip_prefix("0x") {
        i128::from_str_radix(hex, 16).ok()?
    } else if let Some(octal) = unsigned.strip_prefix('0').filter(|value| !value.is_empty()) {
        i128::from_str_radix(octal, 8).ok()?
    } else {
        unsigned.split(':').try_fold(0i128, |total, chunk| {
            total.checked_mul(60)?.checked_add(chunk.parse().ok()?)
        })?
    };
    if compact.starts_with('-') {
        value.checked_neg()
    } else {
        Some(value)
    }
}

fn as_float(source: &str) -> Option<(String, bool)> {
    let value = source.to_ascii_lowercase().replace('_', "");
    let parsed = match value.as_str() {
        ".inf" | "+.inf" => f64::INFINITY,
        "-.inf" => f64::NEG_INFINITY,
        ".nan" => f64::NAN,
        _ => value.parse::<f64>().ok()?,
    };
    let mut repr = if parsed.is_nan() {
        ".nan".into()
    } else if parsed == f64::INFINITY {
        ".inf".into()
    } else if parsed == f64::NEG_INFINITY {
        "-.inf".into()
    } else if parsed != 0.0 && !(0.0001..1e16).contains(&parsed.abs()) {
        let sci = format!("{parsed:e}");
        let (fraction, exponent) = sci.split_once('e')?;
        let exponent = exponent.parse::<i32>().ok()?;
        let dot = if fraction.contains('.') { "" } else { ".0" };
        format!("{fraction}{dot}e{exponent:+03}")
    } else {
        format!("{parsed:?}")
    };
    // Conservative: shortest-round-trip tie handling across implementations
    // is not a byte proof for arbitrary high-precision decimal spellings.
    if parsed.is_finite() && value.chars().filter(char::is_ascii_digit).count() > 14 {
        return None;
    }
    if repr == "-0" {
        repr = "-0.0".into();
    }
    Some((repr, parsed != 0.0))
}

fn as_timestamp(source: &str) -> Option<String> {
    use std::fmt::Write as _;
    let fields = TIMESTAMP_VALUE.captures(source)?;
    let number = |index| fields.get(index)?.as_str().parse::<u16>().ok();
    let (year, month, day) = (number(1)?, number(2)?, number(3)?);
    let february = if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) {
        29
    } else {
        28
    };
    let days = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if year == 0 || day == 0 || day > *days.get(usize::from(month.checked_sub(1)?))? {
        return None;
    }
    let mut result = format!("{year:04}-{month:02}-{day:02}");
    let Some(hour) = number(4) else {
        return Some(result);
    };
    let (minute, second) = (number(5)?, number(6)?);
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let _ = write!(result, " {hour:02}:{minute:02}:{second:02}");
    if let Some(fraction) = fields.get(7) {
        let digits = fraction.as_str();
        let kept = &digits[..digits.len().min(6)];
        if kept.bytes().any(|byte| byte != b'0') {
            result.push('.');
            result.push_str(kept);
            result.push_str(&"0".repeat(6usize.saturating_sub(kept.len())));
        }
    }
    if let Some(tz) = fields.get(8) {
        if tz.as_str() == "Z" {
            result.push_str("+00:00");
        } else {
            let minutes = number(10)? * 60 + number(11).unwrap_or(0);
            if minutes >= 24 * 60 {
                return None;
            }
            let sign = if minutes == 0 {
                "+"
            } else {
                fields.get(9)?.as_str()
            };
            let _ = write!(result, "{sign}{:02}:{:02}", minutes / 60, minutes % 60);
        }
    }
    Some(result)
}

fn as_binary(source: &str) -> Option<String> {
    if !source.is_ascii() {
        return None;
    }
    // SafeLoader uses the permissive CPython decoder. Count padding only
    // inside a partial quartet and ignore non-alphabet characters. The
    // historical interpreter rejects another alphabet run after its padding.
    let is_symbol = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/');
    let mut symbols = Vec::with_capacity(source.len());
    let mut pads = 0;
    let mut finished = false;
    for byte in source.bytes() {
        if finished {
            if is_symbol(byte) {
                return None;
            }
            continue;
        }
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => {
                symbols.push(byte);
                pads = 0;
            }
            b'=' if symbols.len() % 4 >= 2 => {
                pads += 1;
                if symbols.len() % 4 + pads >= 4 {
                    finished = true;
                }
            }
            _ => (),
        }
    }
    if !finished && symbols.len() % 4 != 0 {
        return None;
    }
    const DECODER: general_purpose::GeneralPurpose = general_purpose::GeneralPurpose::new(
        &alphabet::STANDARD,
        general_purpose::GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    DECODER
        .decode(symbols)
        .ok()
        .map(|bytes| general_purpose::STANDARD.encode(bytes))
}

fn scalar(value: String, kind: Kind) -> Node {
    let canonical = match kind {
        Kind::Text => return Node::Text(value.into()),
        Kind::Timestamp => return as_timestamp(&value).map_or(Node::Opaque, Node::Timestamp),
        Kind::Binary => {
            return as_binary(&value).map_or(Node::Opaque, |encoded| Node::Binary(encoded.into()));
        }
        Kind::Merge => return Node::Merge,
        Kind::ValueKey => return Node::ValueKey(value.into()),
        Kind::Null => Some(("null".into(), false)),
        Kind::Bool => {
            let truthy = match value.to_ascii_lowercase().as_str() {
                "true" | "yes" | "on" => true,
                "false" | "no" | "off" => false,
                _ => return Node::Opaque,
            };
            Some((truthy.to_string(), truthy))
        }
        Kind::Int => as_integer(&value).map(|value| (value.to_string(), value != 0)),
        Kind::Float => as_float(&value),
        Kind::Unsupported => None,
    };
    canonical.map_or(Node::Opaque, |(yaml, truthy)| Node::Atom { yaml, truthy })
}

fn tag_kind(
    value: &str,
    style: ScalarStyle,
    tag: Option<&granit_parser::Tag>,
    strict: bool,
) -> Result<Kind, &'static str> {
    let Some(tag) = tag else {
        return Ok(if style == ScalarStyle::Plain {
            implicit(value)
        } else {
            Kind::Text
        });
    };
    // Explicit coercions outside this profile need a constructor proof. Never
    // accept a foreign, unsafe, or unrecognized tag even without a rename.
    Ok(match (tag.handle(), tag.suffix()) {
        ("", "!") if strict => return Err(UNSUPPORTED),
        ("", "!") => implicit(value),
        _ => match tag.suffix_in_namespace("tag:yaml.org,2002:").as_deref() {
            Some("str") => Kind::Text,
            Some("timestamp") => Kind::Timestamp,
            Some("merge") => Kind::Merge,
            Some("value") => Kind::ValueKey,
            Some("bool") => Kind::Bool,
            Some("null") => Kind::Null,
            Some("int") if strict && !INT.is_match(value) => return Err(UNSUPPORTED),
            Some("float") if strict && !FLOAT.is_match(value) => return Err(UNSUPPORTED),
            Some("int") => Kind::Int,
            Some("float") => Kind::Float,
            Some("binary") => Kind::Binary,
            _ => return Err(UNSUPPORTED),
        },
    })
}

fn historical_alias_keys<'a>(source: &'a str, options: &Options) -> Result<Cow<'a, str>, &'static str> {
    let mut source = Cow::Borrowed(source);
    if !source.contains('*') || !source.contains(':') {
        return Ok(source);
    }
    // PyYAML terminates an alias name at a mapping colon. Granit consumes
    // that colon into the alias token. Rewrite only a token Granit actually
    // reports as a plain unresolved alias, never a lookalike in scalar text.
    // A small bounded number of reparses protects malformed archives.
    for _ in 0..64 {
        let mut fix = None;
        for result in Parser::new_from_str_with_options(&source, options.clone()).take(8193) {
            match result {
                Ok((Event::UnresolvedAlias(name), span)) => {
                    let name = name.strip_suffix(':').ok_or(INVALID)?;
                    if name.is_empty()
                        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                    {
                        return Err(INVALID);
                    }
                    let range = span.byte_range().ok_or(INVALID)?;
                    if !source.get(range.end..).and_then(|tail| tail.chars().next()).is_none_or(yaml_space) {
                        return Err(INVALID);
                    }
                    fix = Some(range.end - 1);
                    break;
                }
                Err(_) => return Err(INVALID),
                _ => {}
            }
        }
        let Some(colon) = fix else { return Ok(source); };
        source.to_mut().insert(colon, ' ');
    }
    Err(UNSUPPORTED)
}

fn decode(source: &str, strict: bool) -> Result<(Node, Anchors), &'static str> {
    if source.len() > MAX_YAML_BYTES {
        return Err(UNSUPPORTED);
    }
    if strict
        && !source.chars().all(|ch| {
            matches!(ch,
        '\t' | '\n' | '\r' | '\u{85}' | '\u{20}'..='\u{7e}' | '\u{a0}'..='\u{d7ff}'
                | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}'
            )
        })
    {
        // The historical Reader rejects other controls. The parser still
        // owns where a tab is legal in YAML syntax.
        return Err(UNSUPPORTED);
    }
    let opts = options! {
        block_scalar_eof_without_line_feed: true,
        disallow_directives: true,
        strict_indentation: strict,
        emit_anchor_events: strict,
        emit_unresolved_aliases: true,
        emit_comments: false,
        flow_nesting_limit: 24,
        block_nesting_limit: 24,
    };
    let source = historical_alias_keys(source, &opts)?;
    let mut known_names = BTreeSet::new();
    let mut events = Parser::new_from_str_with_options(&source, opts)
        .take(8193)
        .filter_map(|event| match event {
            Ok((Event::Anchor(_, name), _)) => {
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                    || !known_names.insert(name.into_owned())
                {
                    // Granit rebinds duplicate source anchors. SafeLoader
                    // rejects them instead of picking either declaration.
                    Some(Err(INVALID))
                } else {
                    None
                }
            }
            Ok((event, _)) => Some(Ok(event)),
            Err(_) => Some(Err(INVALID)),
        });
    if !matches!(events.next(), Some(Ok(Event::StreamStart)))
        || !matches!(events.next(), Some(Ok(Event::DocumentStart(false, None))))
    {
        return Err(INVALID);
    }
    let event = events.next().ok_or(INVALID)??;
    let mut state = DecodeState {
        strict,
        anchors: Anchors::new(),
        raw_maps: BTreeMap::new(),
        next_identity: usize::MAX,
        inherited_steps: 0,
        materialized_steps: 0,
    };
    let root = node(event, &mut events, &mut state, 0)?;
    if !matches!(events.next(), Some(Ok(Event::DocumentEnd)))
        || !matches!(events.next(), Some(Ok(Event::StreamEnd)))
        || events.next().is_some()
    {
        return Err(INVALID);
    }
    state.construct_collections(&root)?;
    Ok((root, state.anchors))
}

impl DecodeState {
    fn validate_value(&self, value: &Node) -> Result<(), &'static str> {
        if self.strict
            && matches!(
                resolve(value, &self.anchors)?,
                Node::Opaque | Node::Merge | Node::ValueKey(_)
            )
        {
            return Err(UNSUPPORTED);
        }
        Ok(())
    }

    fn map_id(&self, node: &Node) -> Result<usize, &'static str> {
        match node {
            Node::Reference(id) if self.raw_maps.contains_key(id) => Ok(*id),
            _ => Err(UNSUPPORTED),
        }
    }

    fn flatten(&mut self, id: usize, depth: usize) -> Result<(), &'static str> {
        if depth > 64 {
            return Err(UNSUPPORTED);
        }
        let mut inherited = RawEntries::new();
        let mut offset = 0;
        loop {
            let entries = self.raw_maps.get_mut(&id).ok_or(INVALID)?;
            let Some((key, _)) = entries.get(offset) else {
                break;
            };
            if !matches!(key, MapKey::Merge) {
                offset += 1;
                continue;
            }
            // SafeLoader mutates the raw mapping before following its merge
            // edge. A cyclic reference therefore sees this edge gone, rather
            // than recursively reapplying it or dropping explicit entries.
            let (_, source) = entries.remove(offset);
            let sources = match resolve(&source, &self.anchors)? {
                Node::List(mappings) => mappings
                    .iter()
                    .map(|mapping| self.map_id(mapping))
                    .collect::<Result<Vec<_>, _>>()?,
                _ => vec![self.map_id(&source)?],
            };
            let mut snapshots = Vec::new();
            for source in sources {
                self.flatten(source, depth + 1)?;
                let entries = self.raw_maps.get(&source).ok_or(INVALID)?;
                self.inherited_steps += entries.len();
                if self.inherited_steps > MAX_MAPPING_STEPS {
                    return Err(UNSUPPORTED);
                }
                snapshots.push(entries.clone());
            }
            // A sequence of merge sources is flattened in source order but
            // prepended in reverse, so the first source wins duplicate keys.
            for snapshot in snapshots.into_iter().rev() {
                inherited.extend(snapshot);
            }
        }
        if !inherited.is_empty() {
            let entries = self.raw_maps.get_mut(&id).ok_or(INVALID)?;
            inherited.append(entries);
            *entries = inherited;
        }
        Ok(())
    }

    fn construct_collections(&mut self, root: &Node) -> Result<(), &'static str> {
        let mut pending = VecDeque::new();
        if let Node::Reference(id) = root {
            pending.push_back(*id);
        }
        let mut seen = BTreeSet::new();
        while let Some(id) = pending.pop_front() {
            if !seen.insert(id) {
                continue;
            }
            // SafeLoader first creates collection objects and then drains
            // their constructor generators in discovery order. Flattening
            // keeps the syntax map separate from the constructed dictionary:
            // later merges still reuse original value-node identities.
            if self.raw_maps.contains_key(&id) {
                self.flatten(id, 0)?;
                let entries = self.raw_maps.get(&id).ok_or(INVALID)?;
                let mut ordered = OrderedMap::default();
                for (key, value) in entries {
                    let MapKey::Scalar(key) = key else {
                        return Err(UNSUPPORTED);
                    };
                    // SafeLoader constructs every pair, including a value
                    // later overwritten by a duplicate mapping key.
                    self.validate_value(value)?;
                    if let Node::Reference(value) = value {
                        pending.push_back(*value);
                    }
                    ordered.insert(key.clone(), value.clone(), &mut self.materialized_steps)?;
                }
                let result = if matches!(self.anchors.get(&id), Some(Node::Set(_))) {
                    // Set values are constructed (and validated) above but
                    // discarded, just as SafeLoader uses the mapping's keys.
                    let mut keys: Vec<_> = ordered.entries.into_iter().map(|(key, _)| key).collect();
                    keys.sort_by(|left, right| left.identity.cmp(&right.identity));
                    Node::Set(keys)
                } else {
                    Node::Map(ordered.entries)
                };
                self.anchors.insert(id, result);
            } else if let Some(Node::List(entries)) = self.anchors.get(&id) {
                for value in entries {
                    self.validate_value(value)?;
                    if let Node::Reference(value) = value {
                        pending.push_back(*value);
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct OrderedMap {
    indices: BTreeMap<KeyIdentity, usize>,
    entries: Vec<(ScalarKey, Node)>,
}

impl OrderedMap {
    fn insert(&mut self, key: ScalarKey, value: Node, steps: &mut usize) -> Result<(), &'static str> {
        use std::collections::btree_map::Entry;
        if *steps >= MAX_MAPPING_STEPS {
            return Err(UNSUPPORTED);
        }
        *steps += 1;
        match self.indices.entry(key.identity.clone()) {
            Entry::Occupied(index) => self.entries[*index.get()].1 = value,
            Entry::Vacant(slot) => {
                self.entries.push((key, value));
                slot.insert(self.entries.len() - 1);
            }
        }
        Ok(())
    }
}

fn node<'yaml>(
    event: Event<'yaml>,
    events: &mut impl Iterator<Item = Result<Event<'yaml>, &'static str>>,
    state: &mut DecodeState,
    depth: usize,
) -> Result<Node, &'static str> {
    if depth > 24 {
        return Err(UNSUPPORTED);
    }
    match event {
        Event::Scalar(value, style, anchor, tag) => {
            let kind = tag_kind(&value, style, tag.as_deref(), state.strict)?;
            Ok(bind_anchor(anchor, scalar(value.into_owned(), kind), state))
        }
        Event::Alias(id) => Ok(Node::Reference(id)),
        Event::SequenceStart(_, anchor, tag) => {
            let ordinary = match tag.as_deref() {
                None => true,
                Some(tag) => match tag.suffix_in_namespace("tag:yaml.org,2002:").as_deref() {
                    Some("seq") => true,
                    Some("omap" | "pairs") => false,
                    _ => return Err(UNSUPPORTED),
                },
            };
            let mut list = Vec::new();
            loop {
                let event = events.next().ok_or(INVALID)??;
                if matches!(event, Event::SequenceEnd) {
                    break;
                }
                list.push(node(event, events, state, depth + 1)?);
            }
            let value = if ordinary { Node::List(list) } else {
                // SafeLoader constructs both !!pairs and !!omap as ordered
                // sequences of pairs, and SafeDumper emits tuples as lists.
                let mut pairs = Vec::with_capacity(list.len());
                for item in list {
                    if !matches!(resolve(&item, &state.anchors)?, Node::Map(_)) {
                        return Err(INVALID);
                    }
                    let id = state.map_id(&item)?;
                    let [(MapKey::Scalar(key), value)] = state.raw_maps.get(&id).ok_or(INVALID)?.as_slice() else {
                        return Err(INVALID);
                    };
                    let pair = Node::List(vec![key.spelling.clone(), value.clone()]);
                    pairs.push(bind_anchor(0, pair, state));
                }
                Node::List(pairs)
            };
            Ok(bind_anchor(anchor, value, state))
        }
        Event::MappingStart(_, anchor, tag) => {
            let mut entries = RawEntries::new();
            let set = match tag.as_deref() {
                None => false,
                Some(tag) => match tag.suffix_in_namespace("tag:yaml.org,2002:").as_deref() {
                    Some("map") => false,
                    Some("set") => true,
                    _ => return Err(UNSUPPORTED),
                },
            };
            let mut opaque = false;
            loop {
                let event = events.next().ok_or(INVALID)??;
                if matches!(event, Event::MappingEnd) {
                    break;
                }
                let key = node(event, events, state, depth + 1)?;
                let value = node(events.next().ok_or(INVALID)??, events, state, depth + 1)?;
                match resolve(&key, &state.anchors) {
                    Ok(Node::Merge) => entries.push((MapKey::Merge, value)),
                    Ok(key) => match ScalarKey::new(key) {
                        Ok(key) => entries.push((MapKey::Scalar(key), value)),
                        Err(_) => opaque = true,
                    },
                    _ => opaque = true,
                }
            }
            if opaque {
                Ok(bind_anchor(anchor, Node::Opaque, state))
            } else {
                let kind = if set { Node::Set(Vec::new()) } else { Node::Map(Vec::new()) };
                let placeholder = bind_anchor(anchor, kind, state);
                let Node::Reference(id) = placeholder else {
                    return Err(INVALID);
                };
                state.raw_maps.insert(id, entries);
                Ok(placeholder)
            }
        }
        _ => Err(INVALID),
    }
}

fn python_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

fn yaml_break(ch: char) -> bool {
    matches!(ch, '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn yaml_space(ch: char) -> bool {
    matches!(ch, '\0' | ' ' | '\t' | '\r') || yaml_break(ch)
}

fn yaml_printable(ch: char) -> bool {
    ch == '\n'
        || (' '..='~').contains(&ch)
        || ch == '\u{85}'
        || (('\u{a0}'..='\u{d7ff}').contains(&ch)
            || ('\u{e000}'..='\u{fffd}').contains(&ch)
            || ('\u{10000}'..'\u{10ffff}').contains(&ch))
            && ch != '\u{feff}'
}

fn string_style(value: &str, simple_key: bool) -> char {
    let chars: Vec<char> = value.chars().collect();
    let mut plain = implicit(value) == Kind::Text
        && !value.starts_with(' ')
        && !value.ends_with(' ')
        && !value.starts_with("---")
        && !value.starts_with("...");
    let mut single = true;
    for (index, ch) in chars.iter().copied().enumerate() {
        let prev = index
            .checked_sub(1)
            .and_then(|i| chars.get(i))
            .copied()
            .unwrap_or('\0');
        let next = chars.get(index + 1).copied().unwrap_or('\0');
        if !yaml_printable(ch)
            || ch == ' ' && yaml_break(prev)
            || yaml_break(ch) && prev == ' '
            || simple_key && yaml_break(ch)
        {
            single = false;
        }
        if yaml_break(ch)
            || !yaml_printable(ch)
            || index == 0 && "#,[]{}&*!|>'\"%@`".contains(ch)
            || ch == ':' && yaml_space(next)
            || index == 0 && matches!(ch, '?' | '-') && yaml_space(next)
            || ch == '#' && yaml_space(prev)
        {
            plain = false;
        }
    }
    if plain {
        'p'
    } else if single {
        '\''
    } else {
        '"'
    }
}

fn escaped(value: &str) -> String {
    use std::fmt::Write as _;
    let mut result = String::new();
    for ch in value.chars() {
        let escape = match ch {
            '\0' => Some('0'),
            '\u{7}' => Some('a'),
            '\u{8}' => Some('b'),
            '\t' => Some('t'),
            '\n' => Some('n'),
            '\u{b}' => Some('v'),
            '\u{c}' => Some('f'),
            '\r' => Some('r'),
            '\u{1b}' => Some('e'),
            '"' => Some('"'),
            '\\' => Some('\\'),
            '\u{85}' => Some('N'),
            '\u{2028}' => Some('L'),
            '\u{2029}' => Some('P'),
            _ => None,
        };
        if let Some(escape) = escape {
            result.push('\\');
            result.push(escape);
        } else if (' '..='~').contains(&ch)
            || ('\u{a0}'..='\u{d7ff}').contains(&ch)
            || ('\u{e000}'..='\u{fffd}').contains(&ch) && ch != '\u{feff}'
        {
            result.push(ch);
        } else {
            let code = u32::from(ch);
            let _ = match code {
                0..=0xff => write!(result, "\\x{code:02X}"),
                0x100..=0xffff => write!(result, "\\u{code:04X}"),
                _ => write!(result, "\\U{code:08X}"),
            };
        }
    }
    result
}

fn write_text(
    out: &mut String,
    value: &str,
    indent: usize,
    simple_key: bool,
) -> Result<(), &'static str> {
    write_styled(
        out,
        value,
        indent,
        simple_key,
        string_style(value, simple_key),
    )
}

fn write_styled(
    out: &mut String,
    value: &str,
    indent: usize,
    simple_key: bool,
    style: char,
) -> Result<(), &'static str> {
    if style == '"' {
        let quoted = escaped(value);
        // Double-quoted continuations have a distinct escape wrapping rule.
        // Do not guess its bytes beyond the historical 80-column boundary.
        if !simple_key
            && out.rsplit('\n').next().unwrap_or("").chars().count() + quoted.chars().count() + 2
                > 80
        {
            return Err(UNSUPPORTED);
        }
        out.push('"');
        out.push_str(&quoted);
        out.push('"');
        return Ok(());
    }
    if style == '\'' {
        out.push('\'');
    }
    let chars: Vec<char> = value.chars().collect();
    let mut column = out.rsplit('\n').next().unwrap_or("").chars().count();
    let mut index = 0;
    while index < chars.len() {
        if out.len() > MAX_MARKDOWN_BYTES {
            return Err(UNSUPPORTED);
        }
        let ch = chars[index];
        if yaml_break(ch) {
            // Since source splitting normalizes line endings, only an escaped
            // YAML scalar could produce a non-LF break here. Keep it unproven.
            if ch != '\n' {
                return Err(UNSUPPORTED);
            }
            out.push('\n');
            while index < chars.len() && chars[index] == '\n' {
                out.push('\n');
                index += 1;
            }
            out.push_str(&" ".repeat(indent));
            column = indent;
            continue;
        }
        if ch == ' '
            && !simple_key
            && column > 80
            && (index == 0 || chars[index - 1] != ' ')
            && chars.get(index + 1).is_none_or(|next| *next != ' ')
            && (style == 'p' || index > 0 && index + 1 < chars.len())
        {
            out.push('\n');
            out.push_str(&" ".repeat(indent));
            column = indent;
        } else {
            out.push(ch);
            column += 1;
            if ch == '\'' && style == '\'' {
                out.push(ch);
                column += 1;
            }
        }
        index += 1;
    }
    if style == '\'' {
        out.push('\'');
    }
    Ok(())
}

struct GraphEmitter<'a> {
    anchors: &'a Anchors,
    labels: BTreeMap<usize, Option<usize>>,
    last_label: usize,
    written: BTreeSet<usize>,
}

impl<'a> GraphEmitter<'a> {
    fn new(anchors: &'a Anchors) -> Self {
        Self {
            anchors,
            labels: BTreeMap::new(),
            last_label: 0,
            written: BTreeSet::new(),
        }
    }

    fn assign_labels(&mut self, node: &Node, depth: usize) -> Result<(), &'static str> {
        if depth > 64 {
            return Err(UNSUPPORTED);
        }
        let value = resolve(node, self.anchors)?;
        // SafeDumper ignores identity for primitive strings and numbers, but
        // not for date/time objects. Give ids at the second traversal visit,
        // in that visit order, not in the order of the source anchor names.
        if let Node::Reference(id) = node
            && matches!(value, Node::Map(_) | Node::Set(_) | Node::List(_) | Node::Timestamp(_))
        {
            use std::collections::btree_map::Entry;
            match self.labels.entry(*id) {
                Entry::Vacant(slot) => {
                    slot.insert(None);
                }
                Entry::Occupied(mut slot) => {
                    if slot.get().is_none() {
                        self.last_label += 1;
                        slot.insert(Some(self.last_label));
                    }
                    return Ok(());
                }
            }
        }
        match value {
            Node::Map(entries) => {
                for (_, entry) in entries {
                    self.assign_labels(entry, depth + 1)?;
                }
            }
            Node::List(entries) => {
                for entry in entries {
                    self.assign_labels(entry, depth + 1)?;
                }
            }
            Node::Set(_) | Node::Text(_) | Node::Atom { .. } | Node::Timestamp(_) | Node::Binary(_) => (),
            Node::Reference(_) | Node::Merge | Node::ValueKey(_) | Node::Opaque => {
                return Err(UNSUPPORTED);
            }
        }
        Ok(())
    }

    fn label(&mut self, node: &Node) -> Option<(usize, bool)> {
        let Node::Reference(id) = node else {
            return None;
        };
        let number = self.labels.get(id).copied().flatten()?;
        Some((number, self.written.insert(*id)))
    }

    fn write_root(&mut self, out: &mut String, root: &Node) -> Result<(), &'static str> {
        use std::fmt::Write as _;
        self.assign_labels(root, 0)?;
        if let Some((number, _)) = self.label(root) {
            let _ = writeln!(out, "&id{number:03}");
        }
        self.write_entries(out, resolve(root, self.anchors)?, 0, false)
    }

    fn write_entries(
        &mut self,
        out: &mut String,
        item: &Node,
        depth: usize,
        first_inline: bool,
    ) -> Result<(), &'static str> {
        match item {
            Node::Map(entries) => {
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index != 0 || !first_inline {
                        out.push_str(&" ".repeat(depth));
                    }
                    Self::write_key(out, key, depth)?;
                    out.push(':');
                    self.write_value(out, value, depth + 2, true)?;
                }
            }
            Node::Set(keys) => {
                for key in keys {
                    out.push_str(&" ".repeat(depth));
                    Self::write_key(out, key, depth)?;
                    out.push_str(": null\n");
                }
            }
            Node::List(entries) => {
                for (index, value) in entries.iter().enumerate() {
                    if index != 0 || !first_inline {
                        out.push_str(&" ".repeat(depth));
                    }
                    out.push('-');
                    self.write_value(out, value, depth + 2, false)?;
                }
            }
            _ => return Err(UNSUPPORTED),
        }
        Ok(())
    }

    fn write_key(out: &mut String, key: &ScalarKey, depth: usize) -> Result<(), &'static str> {
        match &key.spelling {
            Node::Text(value) => {
                let simple = !value.is_empty() && value.chars().count() < 128 && !value.chars().any(yaml_break);
                if !simple { out.push_str("? "); }
                write_text(out, value, depth + 2, simple)?;
                if !simple {
                    out.push('\n');
                    out.push_str(&" ".repeat(depth));
                }
            }
            Node::Atom { yaml, .. } => out.push_str(yaml),
            Node::Timestamp(value) => write_styled(out, value, depth + 2, true, 'p')?,
            _ => return Err(UNSUPPORTED),
        }
        Ok(())
    }

    fn write_value(
        &mut self,
        out: &mut String,
        node: &Node,
        depth: usize,
        mapping: bool,
    ) -> Result<(), &'static str> {
        use std::fmt::Write as _;
        if out.len() > MAX_MARKDOWN_BYTES {
            return Err(UNSUPPORTED);
        }
        let mut anchored = false;
        if let Some((number, first)) = self.label(node) {
            if !first {
                let _ = writeln!(out, " *id{number:03}");
                return Ok(());
            }
            let _ = write!(out, " &id{number:03}");
            anchored = true;
        }
        let item = resolve(node, self.anchors)?;
        let inline = !mapping && !anchored;
        match item {
            Node::Map(entries) if !entries.is_empty() => {
                out.push(if inline { ' ' } else { '\n' });
                return self.write_entries(out, item, depth, inline);
            }
            Node::List(entries) if !entries.is_empty() => {
                out.push(if inline { ' ' } else { '\n' });
                return self.write_entries(
                    out,
                    item,
                    if mapping { depth - 2 } else { depth },
                    inline,
                );
            }
            Node::Set(keys) if !keys.is_empty() => {
                out.push_str(" !!set\n");
                return self.write_entries(out, item, depth, false);
            }
            _ => (),
        }
        out.push(' ');
        match item {
            Node::Text(value) => write_text(out, value, depth, false)?,
            Node::Atom { yaml, .. } => out.push_str(yaml),
            Node::Timestamp(value) => write_styled(out, value, depth, false, 'p')?,
            Node::Binary(encoded) => {
                if encoded.is_empty() {
                    out.push_str("!!binary \"\"");
                } else {
                    out.push_str("!!binary |");
                    for line in encoded.as_bytes().chunks(76) {
                        out.push('\n');
                        out.push_str(&" ".repeat(depth));
                        // Canonical base64 is ASCII and splits at byte boundaries.
                        out.push_str(std::str::from_utf8(line).map_err(|_| INVALID)?);
                    }
                }
            }
            Node::List(_) => out.push_str("[]"),
            Node::Map(_) => out.push_str("{}"),
            Node::Set(_) => out.push_str("!!set {}"),
            Node::Reference(_) | Node::Merge | Node::ValueKey(_) | Node::Opaque => {
                return Err(UNSUPPORTED);
            }
        }
        out.push('\n');
        Ok(())
    }
}

fn python_lines(value: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut cursor = 0;
    let mut chars = value.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if matches!(ch, '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1e}') || yaml_break(ch) {
            lines.push(&value[cursor..index]);
            cursor = index + ch.len_utf8();
            if ch == '\r' && matches!(chars.peek(), Some((_, '\n'))) {
                chars.next();
                cursor += 1;
            }
        }
    }
    if cursor < value.len() {
        lines.push(&value[cursor..]);
    }
    lines
}

fn normalized_name(value: &str) -> String {
    let mut result = String::new();
    let mut separator = false;
    for ch in value.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if separator && !result.is_empty() {
                result.push('-');
            }
            result.push(ch);
            separator = false;
        } else {
            separator = true;
        }
    }
    result
}

pub(super) fn render(source: &str, old_code: &str, chosen: &str) -> Result<String, &'static str> {
    let unchanged = old_code == chosen;
    // Validate the actual historical bytes to publish, including its initial
    // strip before SafeLoader inspects the frontmatter.
    let source = if unchanged {
        source.trim_matches(python_whitespace)
    } else {
        source
    };
    let lines = python_lines(source.trim_start_matches('\u{feff}'));
    let marker = |line: &&str| line.trim_matches(python_whitespace) == "---";
    if !lines.first().is_some_and(marker) {
        return Err(INVALID);
    }
    let end = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| marker(line))
        .map(|(index, _)| index)
        .ok_or(INVALID)?;
    let (mut metadata, mut anchors) = decode(&lines[1..end].join("\n"), true)?;
    let Node::Map(entries) = resolve(&metadata, &anchors)? else {
        return Err(UNSUPPORTED);
    };
    let name = entries
        .iter()
        .position(|(key, _)| key.text() == Some("name"))
        .ok_or(INVALID)?;
    let raw_name: &str = match resolve(&entries[name].1, &anchors)? {
        Node::Text(value) => value,
        Node::Atom { yaml, truthy: true } | Node::Timestamp(yaml) => yaml,
        _ => return Err(INVALID),
    };
    if normalized_name(raw_name) != old_code
        || !entries
            .iter()
            .find(|(key, _)| key.text() == Some("description"))
            .map(|(_, value)| resolve(value, &anchors))
            .transpose()?
            .is_some_and(Node::truthy)
    {
        return Err(INVALID);
    }
    if unchanged {
        // No re-encoding for a non-collision. Keep the original BOM and line
        // endings, just as the historical Python path did.
        return Ok(format!("{source}\n"));
    }
    let root = match &mut metadata {
        Node::Reference(id) => anchors.get_mut(id).ok_or(INVALID)?,
        node => node,
    };
    let Node::Map(entries) = root else {
        return Err(INVALID);
    };
    entries[name].1 = Node::Text(chosen.into());
    let mut output = String::from("---\n");
    let mut emitter = GraphEmitter::new(&anchors);
    emitter.write_root(&mut output, &metadata)?;
    output.push_str("---\n");
    output.push_str(&lines[end + 1..].join("\n"));
    output.push('\n');
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_historical_safe_dump_bytes_across_common_metadata_forms() {
        // Expected bytes come from the deployed PyYAML SafeDumper with
        // allow_unicode=True, sort_keys=False, and its default 80 columns.
        let cases = [
            (
                "name: old\ndescription: \"Unicode : été et apostrophe d'un ami\"\nmetadata: {authors: [Premier, Deuxième], flags: [yes, false, \"on\", 0x10]}",
                "name: renamed\ndescription: 'Unicode : été et apostrophe d''un ami'\nmetadata:\n  authors:\n  - Premier\n  - Deuxième\n  flags:\n  - true\n  - false\n  - 'on'\n  - 16\n",
            ),
            (
                "name: old\ndescription: |\n  première ligne\n  seconde ligne\nitems: [[1, 2], {nested: [1, {blue: yes}]}]",
                "name: renamed\ndescription: 'première ligne\n\n  seconde ligne\n\n  '\nitems:\n- - 1\n  - 2\n- nested:\n  - 1\n  - blue: true\n",
            ),
            (
                "name: old\ndescription: \"Line\\twith a tab\"\nsettings: {float: 1.7, infinity: .Inf, negative_zero: -0.0, tiny: 1.2e-05}",
                "name: renamed\ndescription: \"Line\\twith a tab\"\nsettings:\n  float: 1.7\n  infinity: .inf\n  negative_zero: -0.0\n  tiny: 1.2e-05\n",
            ),
            (
                "name: old\ndescription: \"segment segment segment segment segment segment segment segment segment segment segment segment segment segment segment segment\"",
                "name: renamed\ndescription: segment segment segment segment segment segment segment segment segment\n  segment segment segment segment segment segment segment\n",
            ),
        ];
        for (yaml, expected) in cases {
            let source = format!(
                "---\r\n{}\r\n---\r\n\r\nSynthetic body.\r\n",
                yaml.replace('\n', "\r\n")
            );
            assert_eq!(
                render(&source, "old", "renamed"),
                Ok(format!("---\n{expected}---\n\nSynthetic body.\n")),
            );
            assert_eq!(
                render(&source, "old", "old"),
                Ok(format!("{}\n", source.trim_end())),
            );
        }
    }

    #[test]
    fn never_substitutes_a_guessed_encoding_or_validation_for_opaque_yaml() {
        assert_eq!(
            render(
                "---\nname: old\ndescription: archive\nunknown: !external hello\n---\n",
                "old",
                "old"
            ),
            Err(UNSUPPORTED),
        );
    }

    #[test]
    fn unchanged_validation_preserves_bytes_and_checks_every_constructed_node() {
        let content = "  \n\u{feff}---\nname: OLD\ndescription: Écriture d’archive\na: &box {<<: *box, payload: !!binary 'Zg==', expires: 2020-07-14}\nb: *box\n---\nOriginal à conserver.\n\n";
        assert_eq!(
            render(content, "old", "old"),
            Ok(format!("{}\n", content.trim())),
        );
        for yaml in [
            "payload: !!binary 'Zg='",
            "payload: [!!bool maybe]",
            "payload: !!binary 'Zg='\npayload: replaced",
            "one: &repeated good\ntwo: &repeated bad",
            "payload: 1900-02-29",
            "payload: =",
            "payload: \u{7f}",
            "payload: !!omap [{x: 1, y: 2}]",
        ] {
            assert!(
                render(
                    &format!("---\nname: old\ndescription: Old text.\n{yaml}\n---\nBody.\n"),
                    "old",
                    "old",
                )
                .is_err(),
                "{yaml}"
            );
        }
    }

    #[test]
    fn archive_renderer_preserves_yaml_collection_types_and_python_key_equivalence() {
        let archive = concat!(
            "---\nname: old\ndescription: An archive.\n",
            "flags: !!set {omega: discarded, alpha: null}\n",
            "typed: {true: once, 1.0: replaced, 42: count, '42': text}\n",
            "order: !!omap [{x: 1}, {second: true}, {x: 2}]\n",
            "pairs: !!pairs [{x: [one, two]}]\n---\nBody.\n",
        );
        assert_eq!(render(archive, "old", "old").as_deref(), Ok(archive));
        let expected = concat!(
            "---\nname: new\ndescription: An archive.\nflags: !!set\n  alpha: null\n  omega: null\n",
            "typed:\n  true: replaced\n  42: count\n  '42': text\n",
            "order:\n- - x\n  - 1\n- - second\n  - true\n- - x\n  - 2\n",
            "pairs:\n- - x\n  - - one\n    - two\n---\nBody.\n",
        );
        assert_eq!(render(archive, "old", "new").as_deref(), Ok(expected));
        let old_order = expected.replace("  alpha: null\n  omega: null", "  omega: null\n  alpha: null");
        assert!(same_unordered_archive(expected, &old_order));
        assert!(!same_unordered_archive(expected, &old_order.replace("count", "operator edit")));
        assert!(!same_unordered_archive(expected, &old_order.replace("Body.", "New body.")));
    }

    #[test]
    fn safe_dump_preserves_alias_identity_numbering_and_recursive_shapes() {
        // Historical SafeLoader/SafeDumper oracle. The integer ids depend on
        // second traversals, not original anchor order or spelling.
        let corpus = [
            (
                "name: old\ndescription: Some docs\nfirst: &first {}\nsecond: &second [one]\nuse_second: *second\nuse_first: *first",
                "name: renamed\ndescription: Some docs\nfirst: &id002 {}\nsecond: &id001\n- one\nuse_second: *id001\nuse_first: *id002\n",
            ),
            (
                "name: old\ndescription: Some docs\nouter: [&map {alpha: 1}, &list [a,b], *map, *list]",
                "name: renamed\ndescription: Some docs\nouter:\n- &id001\n  alpha: 1\n- &id002\n  - a\n  - b\n- *id001\n- *id002\n",
            ),
            (
                "&root\nname: old\ndescription: Some docs\ncopy: *root",
                "&id001\nname: renamed\ndescription: Some docs\ncopy: *id001\n",
            ),
            (
                "name: old\ndescription: Some docs\nkey: &loop [*loop]",
                "name: renamed\ndescription: Some docs\nkey: &id001\n- *id001\n",
            ),
            (
                "name: &name old\ndescription: *name\nextra:\n  *name: *name\nliteral: '*name: text'",
                "name: renamed\ndescription: old\nextra:\n  old: old\nliteral: '*name: text'\n",
            ),
            (
                "name: old\ndescription: Some docs\norder: [&node {first: &a [1]}, *a, *node]",
                "name: renamed\ndescription: Some docs\norder:\n- &id002\n  first: &id001\n  - 1\n- *id001\n- *id002\n",
            ),
        ];
        for (yaml, expected) in corpus {
            assert_eq!(
                render(&format!("---\n{yaml}\n---\nBody.\n"), "old", "renamed"),
                Ok(format!("---\n{expected}---\nBody.\n")),
            );
        }
    }

    #[test]
    fn safe_dump_preserves_timestamp_rounding_and_mapping_merge_order() {
        let corpus = [
            (
                "name: old\ndescription: Some docs\ndate: &date 2000-02-29\noriginal: *date\nlocal: 2020-7-8t7:30:01.00100001\nutc: &t 2020-7-8T7:30:01.1234569Z\nalias: *t\nwest: 2020-07-08 07:30:01.0000001 -0:30\ncarry: 2020-07-08 07:30:01 +01:99\nexplicit: !!timestamp '2020-7-8'",
                "name: renamed\ndescription: Some docs\ndate: &id001 2000-02-29\noriginal: *id001\nlocal: 2020-07-08 07:30:01.001000\nutc: &id002 2020-07-08 07:30:01.123456+00:00\nalias: *id002\nwest: 2020-07-08 07:30:01-00:30\ncarry: 2020-07-08 07:30:01+02:39\nexplicit: 2020-07-08\n",
            ),
            (
                "name: old\ndescription: Some docs\nfirst: &first {overlap: first, shared: {note: Synthetic}, first_key: 1}\nsecond: &second {loop: [a], overlap: second}\nmerged:\n  <<: [*first, *second]\n  first_key: 3\n  final: Synthetic",
                "name: renamed\ndescription: Some docs\nfirst:\n  overlap: first\n  shared: &id002\n    note: Synthetic\n  first_key: 1\nsecond:\n  loop: &id001\n  - a\n  overlap: second\nmerged:\n  loop: *id001\n  overlap: first\n  shared: *id002\n  first_key: 3\n  final: Synthetic\n",
            ),
            (
                "name: old\ndescription: Some docs\nmerge: {<<: {first: 1, replaced: before}, replaced: now, first: 3, replaced: later, '=': user}",
                "name: renamed\ndescription: Some docs\nmerge:\n  first: 3\n  replaced: later\n  '=': user\n",
            ),
            (
                "name: old\ndescription: Some docs\nvalues: [!!bool 'yEs', !!int '0x10', !!float '0.5', !!null 'any']",
                "name: renamed\ndescription: Some docs\nvalues:\n- true\n- 16\n- 0.5\n- null\n",
            ),
        ];
        for (yaml, expected) in corpus {
            assert_eq!(
                render(&format!("---\n{yaml}\n---\nBody.\n"), "old", "renamed"),
                Ok(format!("---\n{expected}---\nBody.\n")),
            );
        }
        for invalid in ["1900-02-29", "2000-02-29T00:00:00+24:00"] {
            assert!(
                render(
                    &format!(
                        "---\nname: old\ndescription: Some docs\ndate: {invalid}\n---\nBody.\n"
                    ),
                    "old",
                    "renamed",
                )
                .is_err()
            );
        }
    }

    #[test]
    fn safe_dump_preserves_binary_tags_wrapping_and_ignores_scalar_alias_identity() {
        let line = "YWFh".repeat(19);
        let input = format!(
            "---\nname: old\ndescription: Some docs\ndata: &data !!binary '=c3ludGhl*dGljIQ==!!!'\nagain: *data\nempty: !!binary ''\nnoncanonical: !!binary 'Zh=='\nlong: [!!binary {line}YQ==]\n---\nBody.\n",
        );
        assert_eq!(
            render(&input, "old", "renamed"),
            Ok(format!(
                "---\nname: renamed\ndescription: Some docs\ndata: !!binary |\n  c3ludGhldGljIQ==\nagain: !!binary |\n  c3ludGhldGljIQ==\nempty: !!binary \"\"\nnoncanonical: !!binary |\n  Zg==\nlong:\n- !!binary |\n  {line}\n  YQ==\n---\nBody.\n",
            )),
        );
        for invalid in ["é", "Zg=", "Z", "Zg==alphabet"] {
            assert!(render(
                &format!("---\nname: old\ndescription: Some docs\ndata: !!binary '{invalid}'\n---\nBody.\n"),
                "old", "renamed",
            ).is_err());
        }
    }

    #[test]
    fn cyclic_mapping_merges_follow_the_same_mutating_flatten_order_as_safe_loader() {
        let corpus = [
            (
                "name: old\ndescription: Some docs\nmerge: &self {<<: *self, note: Synthetic}",
                "name: renamed\ndescription: Some docs\nmerge:\n  note: Synthetic\n",
            ),
            (
                "name: old\ndescription: Some docs\nroot: &a\n  <<: &b\n    <<: *a\n    from_b: 2\n  from_a: 1\nbackup: *b",
                "name: renamed\ndescription: Some docs\nroot:\n  from_a: 1\n  from_b: 2\nbackup:\n  from_a: 1\n  from_b: 2\n",
            ),
            (
                "name: old\ndescription: Some docs\nfirst: &first {<<: [*first, {old: first}], changed: old}\nsecond: {<<: *first, changed: new}",
                "name: renamed\ndescription: Some docs\nfirst:\n  old: first\n  changed: old\nsecond:\n  old: first\n  changed: new\n",
            ),
            (
                "&root\nname: old\ndescription: Some docs\n<<: *root\nowner: Synthetic",
                "name: renamed\ndescription: Some docs\nowner: Synthetic\n",
            ),
        ];
        for (yaml, expected) in corpus {
            assert_eq!(
                render(&format!("---\n{yaml}\n---\nBody.\n"), "old", "renamed"),
                Ok(format!("---\n{expected}---\nBody.\n")),
            );
        }
    }
}
