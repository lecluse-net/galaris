//! Invoice and quote questions need both the requested identifier and a field.
use super::{LazyLock, Regex, fold, phrase};

const PAYMENT: &[&str] = &[
    "echeance",
    "echeances",
    "date limite de paiement",
    "date limite",
    "due date",
    "payment deadline",
    "a regler avant",
    "a payer avant",
    "payable avant",
    "payment due",
    "pay by",
];
const AMOUNT: &[&str] = &[
    "montant",
    "montants",
    "total",
    "totaux",
    "amount",
    "amounts",
    "grand total",
    "amount due",
    "net a payer",
    "total ttc",
    "montant total",
];

pub(crate) struct ReferenceQuestion {
    pub(crate) references: Vec<String>,
    pub(crate) fields: Vec<&'static str>,
}

fn identifiers(text: &str) -> impl Iterator<Item = &str> {
    static CODE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[a-z][a-z0-9]*(?:-[a-z0-9]+)+").unwrap());
    let bound = |c: char| c.is_alphanumeric() || matches!(c, '_' | '/' | '-');
    CODE.find_iter(text)
        .filter(move |m| {
            let after = &text[m.end()..];
            !text[..m.start()].chars().next_back().is_some_and(bound)
                && !after.starts_with(bound)
                && !after
                    .strip_prefix('.')
                    .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
        })
        .map(|m| m.as_str())
}

fn contains(words: &str, aliases: &[&str]) -> bool {
    aliases
        .iter()
        .any(|alias| words.contains(&format!(" {alias} ")))
}

impl ReferenceQuestion {
    pub(crate) fn matches_reference(&self, text: &str) -> bool {
        identifiers(&fold(text)).any(|code| self.references.iter().any(|s| s == code))
    }

    pub(crate) fn has_evidence(&self, title: &str, passages: &[&str]) -> bool {
        (self.matches_reference(title) || passages.iter().any(|part| self.matches_reference(part)))
            && passages
                .iter()
                .any(|part| contains(&phrase(part), &self.fields))
    }
}

pub(crate) fn reference_question(query: &str) -> Option<ReferenceQuestion> {
    static RAW: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"["«»“”]|\b(?i:or)\b|(?:^|\s)-"#).unwrap());
    if query.is_empty() || query.chars().count() > 8000 || RAW.is_match(query) {
        return None;
    }
    let mut references = Vec::new();
    for code in identifiers(&fold(query)) {
        if code.len() <= 48
            && code.bytes().any(|c| c.is_ascii_digit())
            && !references.iter().any(|s| s == code)
        {
            references.push(code.to_owned());
            if references.len() > 8 {
                return None;
            }
        }
    }
    if references.is_empty() {
        return None;
    }
    let words = phrase(query);
    let mut fields = Vec::new();
    if contains(&words, PAYMENT)
        || contains(
            &words,
            &["deadline", "quand faut il regler", "quand faut il payer"],
        )
        || words.contains(" when ") && words.contains(" due ")
    {
        fields.extend_from_slice(PAYMENT);
    }
    if contains(&words, AMOUNT)
        || contains(
            &words,
            &["how much", "combien dois je payer", "combien faut il payer"],
        )
    {
        fields.extend_from_slice(AMOUNT);
    }
    (!fields.is_empty()).then_some(ReferenceQuestion { references, fields })
}
