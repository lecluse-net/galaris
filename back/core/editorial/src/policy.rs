use crate::{Error, Profile, uri};
use regex::Regex;
use std::{collections::BTreeMap, sync::LazyLock};

pub(crate) const TAGS: &str =
    "p h1 h2 h3 h4 h5 h6 strong em u s blockquote ul ol li hr a table thead tbody tfoot tr th td pre code br mark span img figure figcaption caption colgroup col sub sup";
pub(crate) const VOID: &str = "br hr img col input source wbr";
pub(crate) const DOCUMENT_TAGS: &str =
    "script style div section article main header footer nav aside form label input button select option optgroup textarea fieldset legend output progress meter datalist details summary canvas svg g path rect circle ellipse line polyline polygon text tspan defs lineargradient radialgradient stop clippath mask use symbol title desc audio video source wbr";
pub(crate) const STYLES: &str =
    "text-align background-color color width height aspect-ratio border-color border-style border-width border border-collapse padding vertical-align float margin-left margin-right font-family font-size list-style-type";
pub(crate) const REFERENCE_ATTRIBUTES: &str =
    "data-resource-mode data-resource-border data-resource-shadow data-resource-size data-resource-image data-resource-card";
pub(crate) const ATTRIBUTES: &[(&str, &str)] = &[
    ("a", "href title rel target"), ("ol", "start reversed"), ("li", "value data-checked"),
    ("th", "colspan rowspan colwidth"), ("td", "colspan rowspan colwidth"),
    ("code", "class data-code-lines data-code-nowrap"), ("img", "src alt title width height"),
    ("mark", "data-color"), ("span", "data-math"), ("p", "data-math"),
];
const COLORS: &str =
    "black white red green blue yellow orange purple gray grey silver maroon navy teal lime aqua fuchsia transparent currentcolor";
const BORDER_TYPES: &str = "solid dashed dotted double groove ridge inset outset";
const CLASSES: &str = include_str!("editorial_classes.txt");
pub(crate) const LINK_ERROR: &str = concat!(
    "Invalid link reference. Use an HTTP(S) or mailto link, or the exact canonical ",
    "resource URI returned by File Sharing. Resource links are opened inside Galaris ",
    "with the reader's current permissions.",
);

pub(crate) fn has(words: &str, value: &str) -> bool {
    words.split_ascii_whitespace().any(|entry| entry == value)
}

fn color(value: &str) -> bool {
    static COLOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"\A(?:#[0-9a-f]{3}(?:[0-9a-f]{3})?|(?:rgb|hsl)a?\([0-9.,% /]{1,65}\))\z",
    ).expect("static editorial color grammar"));
    has(COLORS, value) || COLOR.is_match(value)
}

fn length(value: &str, max: f64) -> bool {
    static LENGTH: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"\A([0-9]+(?:\.[0-9]+)?)(px|pt|em|rem|%)?\z",
    ).expect("static editorial length grammar"));
    LENGTH.captures(value).is_some_and(|c| {
        let bound = if c.get(2).is_some_and(|unit| unit.as_str() == "%") { 100.0 } else { max };
        c[1].parse::<f64>().is_ok_and(|value| (0.0..=bound).contains(&value))
    })
}

fn border(value: &str) -> bool {
    if value == "none" {
        return true;
    }
    let mut fields = value.splitn(3, ' ');
    matches!((fields.next(), fields.next(), fields.next()), (Some(size), Some(kind), Some(tint))
        if size.ends_with("px") && length(size, 100.0) && has(BORDER_TYPES, kind) && color(tint))
}

pub(crate) fn style(value: &str) -> Result<String, Error> {
    static ASPECT: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"\A[0-9.]{1,8}\s*/\s*[0-9.]{1,8}\z",
    ).expect("static editorial aspect grammar"));
    let mut declarations = BTreeMap::new();
    for declaration in value.split(';').filter(|part| !part.trim().is_empty()) {
        let Some((name, value)) = declaration.split_once(':') else {
            return Err(Error::invalid("Unsupported editorial style."));
        };
        let (name, value) = (name.trim().to_ascii_lowercase(), value.trim().to_ascii_lowercase());
        let valid = match name.as_str() {
            "text-align" => has("left center right justify", &value),
            "color" | "background-color" | "border-color" => value == "inherit" || color(&value),
            "width" | "height" => length(&value, 1600.0),
            "padding" | "border-width" | "font-size" => length(&value, 100.0),
            "margin-left" | "margin-right" => value == "auto" || length(&value, 320.0),
            "border-style" => value == "none" || has(BORDER_TYPES, &value),
            "border-collapse" => has("collapse separate", &value),
            "border" => border(&value),
            "vertical-align" => has("top middle bottom baseline", &value),
            "float" => has("left right none", &value),
            "aspect-ratio" => ASPECT.is_match(&value),
            "font-family" => value.split(',').all(|font| matches!(
                font.trim_matches([' ', '"', '\'']),
                "arial" | "helvetica" | "sans-serif" | "georgia" | "serif" | "times new roman"
                | "courier new" | "courier" | "monospace" | "verdana" | "tahoma" | "trebuchet ms"
            )),
            "list-style-type" => has(
                "disc circle square decimal decimal-leading-zero lower-roman upper-roman lower-latin upper-latin lower-alpha upper-alpha",
                &value,
            ),
            _ => false,
        };
        if !valid {
            return Err(Error::invalid("Unsupported editorial style."));
        }
        declarations.insert(name, value);
    }
    Ok(declarations.into_iter().map(|(key, value)| format!("{key}: {value}")).collect::<Vec<_>>().join("; "))
}

pub(crate) fn code_class(tag: &str, value: &str) -> bool {
    tag == "code" && value.strip_prefix("language-").is_some_and(|language| {
        (1..=40).contains(&language.len()) && language.bytes().all(|ch| ch.is_ascii_alphanumeric() || b"_+-".contains(&ch))
    })
}

pub(crate) fn editorial_classes(value: &str) -> bool {
    value.split_whitespace().all(|class| has(CLASSES, class))
}

pub(crate) fn duplicate_attribute(profile: Profile, tag: &str, candidates: impl Iterator<Item = String>) -> Error {
    if profile == Profile::Document && tag != "img" {
        return Error::invalid("Invalid or duplicate HTML attribute.");
    }
    let mut candidates = candidates;
    let only = candidates.next();
    match (only, candidates.next()) {
        (Some(name), None) => Error::invalid(format!("Attribute '{name}' is not allowed.")),
        _ => Error::unsupported("Duplicate HTML attribute without an unambiguous tokenizer name."),
    }
}

fn decimal(value: &str, min: u16, max: u16) -> bool {
    value.bytes().all(|ch| ch.is_ascii_digit()) && value.parse::<u16>().is_ok_and(|n| (min..=max).contains(&n))
}

pub(crate) fn attribute(
    tag: &str, key: &str, value: &str, profile: Profile, legacy_links: bool,
) -> Result<String, Error> {
    if has(REFERENCE_ATTRIBUTES, key) {
        return if profile == Profile::RichText {
            Err(Error::invalid("Invalid document reference presentation."))
        } else {
            // Embedded cards carry another strict HTML fragment in an attribute.
            Err(Error::unsupported("Document reference presentation requires the full policy."))
        };
    }
    if key == "data-math" && !matches!((tag, value), ("span", "inline") | ("p", "block")) {
        return Err(Error::invalid("Unsupported equation format."));
    }
    if key == "href" && !(uri::link(value).is_some() || legacy_links || profile == Profile::Document && value.starts_with('#')) {
        return Err(Error::invalid(LINK_ERROR));
    }
    if profile == Profile::Document && tag != "img" {
        static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[a-z_][a-z0-9_.:-]*\z")
            .expect("static HTML attribute grammar"));
        if !ATTRIBUTE.is_match(key) {
            return Err(Error::invalid("Invalid or duplicate HTML attribute."));
        }
        return match key {
            "data-html-page" => Err(Error::invalid("Archived page markers cannot be written.")),
            "data-checked" if tag != "li" || !has("true false", value) => Err(Error::invalid("Unsupported checklist state.")),
            "data-code-lines" | "data-code-nowrap" if tag != "code" || value != "true" => {
                Err(Error::invalid("Unsupported code display option."))
            }
            "src" if tag == "script" && !uri::script_src(value) => {
                Err(Error::invalid("Scripts must use an approved HTTPS library CDN."))
            }
            _ => Ok(value.to_owned()),
        };
    }
    if !has("style class", key) && !ATTRIBUTES.iter().any(|&(element, attrs)| tag == element && has(attrs, key)) {
        return Err(Error::invalid(format!("Attribute '{key}' is not allowed.")));
    }
    match key {
        "style" => style(value),
        "src" if !uri::attachment(value) => Err(Error::invalid("An image must reference a document attachment.")),
        "colspan" | "rowspan" | "width" | "height" | "start" | "value" => {
            let max = if tag == "img" && has("width height", key) { 16_000 } else { 1000 };
            decimal(value, 1, max).then(|| value.to_owned()).ok_or_else(|| Error::invalid(format!("Invalid {key}.")))
        }
        "data-code-lines" | "data-code-nowrap" if value != "true" => Err(Error::invalid("Unsupported code display option.")),
        "data-checked" if !has("true false", value) => Err(Error::invalid("Unsupported checklist state.")),
        "colwidth" if !value.split(',').all(|width| decimal(width, 0, 1600)) => Err(Error::invalid("Invalid column widths.")),
        "class" if !code_class(tag, value) && (value.trim().is_empty() || !editorial_classes(value)) => {
            Err(Error::invalid("Unsupported editorial class."))
        }
        "data-color" if !has("#fff59d #a5d6a7 #90caf9 #f48fb1", value) => Err(Error::invalid("Unsupported highlight color.")),
        "target" if !has("_blank _self", value) => Err(Error::invalid("Unsupported link target.")),
        "rel" => Ok("noopener noreferrer".into()),
        _ => Ok(value.to_owned()),
    }
}
