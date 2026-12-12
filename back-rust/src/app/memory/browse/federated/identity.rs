//! A role, alias or contact must be asserted about the requested subject.
//! Mere co-occurrence of names and keywords is insufficient.
use super::{STOPWORDS, fold, names_with_limit, stem, terms};
use regex::Regex;
use std::sync::LazyLock;
use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};

#[derive(Clone, Copy, Debug)]
enum Kind {
    Role,
    Alias,
    Contact,
}

#[derive(Clone, Debug)]
pub(super) struct Attribute {
    kind: Kind,
    name: Vec<String>,
    project: bool,
    old_project: bool,
}

const ALIAS: &str = r"(?:surnom|sobriquet|nom de code|nickname|code[ -]?name|alias)";
const NAME: &str = r"[A-ZÀ-ÖØ-Þ]\p{L}*(?:[ -][A-ZÀ-ÖØ-Þ]\p{L}*){0,3}";
const CONTACT: &str = r"(?:contact|point de contact|interlocut(?:eur|rice)|r[ée]f[ée]rente?|point of contact|contact person)";
const TOPIC: &str = r"(?P<topic>[\w'’ -]{1,80})";

fn pattern(source: &str) -> Regex {
    Regex::new(
        &source
            .replace("@alias", ALIAS)
            .replace("@name", NAME)
            .replace("@actor", &format!("(?P<actor>{NAME})"))
            .replace("@contact", CONTACT)
            .replace("@topic", TOPIC),
    )
    .unwrap()
}

static PROJECT: LazyLock<Regex> = LazyLock::new(|| pattern(r"\b(?:projet|project)\b"));
static OLD_PROJECT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"\b(?:ancien|anciennement|old|former|previous)\s+(?:projet|project)\b")
});
static ALIAS_REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"^(?:(?:quel|quelle|what|which)\s+(?:(?:est|etait|is|was)\s+)?",
        r"|(?:rappelle[- ]moi|donne[- ]moi|remind me of|tell me|give me)\s+)",
        r"(?:(?:le|son|the|their|his|her|private|ancien|old)\s+)*@alias",
        r"(?:\s+(?:prive|utilise|used)){0,2}\s+(?:de\b|du\b|d['’]|of\b|for\b|pour\b)",
        r"|^what (?:is|was) [\w -]{1,90}['’]s (?:private )?@alias\s*[?.!]*$"
    ))
});
static ROLE_REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\bde quoi s['’]occupe\b|\bwhat does .{1,60} (?:handle|do(?: for a living)?)\s*[?.!]*$",
        r"|\b(?:quel(?:le)?s?|what|which|rappell?er?(?:-moi)?|redonne|donne|remind me of|tell me|give me)\s+",
        r"(?:(?:est|sont|is|are|le|la|les|son|sa|ses|the|their|his|her|my|me|moi)\s+)*",
        r"(?:roles?|responsabilites?|responsibilities|job title|fonction|profession)\b",
        r"(?:\s*(?:[?.!]|$)|\s+(?:de\b|du\b|d['’]|of\b))",
        r"|\b(?:what (?:is|are)|remind me of|tell me) [\w -]{1,90}['’]s\s+(?:role|responsibilities|job title)\s*[?.!]*$"
    ))
});
static CONTACT_REQUESTS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [
    r"^(?:qui est (?:le|la|notre)|who is (?:the|our)) @contact (?:pour|de|du|for|on) @topic$",
    r"^(?:who (?:should|can|do) (?:i|we) (?:contact|speak (?:to|with)|talk to)|[aà] qui (?:dois-je|peut-on|puis-je) (?:parler|m['’]adresser)) (?:about|for|pour|de) @topic$",
    r"^@topic,\s*(?:je dois en parler [aà] qui|[aà] qui (?:dois-je|puis-je) m['’]adresser)$",
].map(pattern)
});

fn topic(value: &str) -> Vec<String> {
    static PROJECT_LABEL: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"^(?:(?:le|la|the) )?(?:projet|project)\s+|\s+project$"));
    terms(&PROJECT_LABEL.replace_all(fold(value).trim(), ""))
}

pub(super) fn parse(query: &str) -> Option<Attribute> {
    static MULTIPLE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r#"\b(?:et|and|or|mais|but|sans|except|without|instead|comment|how|pourquoi|why)\b|[;"«»“”]|://"#,
        )
    });
    static OR: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\bou\b"));
    static FOLLOW_UP: LazyLock<Regex> = LazyLock::new(|| pattern(r"[?!.]\s+\w"));
    static FILLER: LazyLock<Vec<String>> = LazyLock::new(|| {
        terms("role fonction profession nickname alias surnom nom code can give tell")
    });
    let text = fold(query);
    if MULTIPLE.is_match(&text) || OR.is_match(query) {
        return None;
    }
    for request in CONTACT_REQUESTS.iter() {
        if let Some(found) = request.captures(text.trim().trim_end_matches(['?', '!', '.', ' '])) {
            let name = topic(&found["topic"]);
            if (1..=6).contains(&name.len()) {
                return Some(Attribute {
                    kind: Kind::Contact,
                    name,
                    project: true,
                    old_project: false,
                });
            }
        }
    }
    if text.matches('?').count() > 1 {
        return None;
    }
    let kind = match (
        ROLE_REQUEST.is_match(&text),
        ALIAS_REQUEST.is_match(text.trim()),
    ) {
        (true, false) => Kind::Role,
        (false, true) if !FOLLOW_UP.is_match(&text) => Kind::Alias,
        _ => return None,
    };
    let mut groups = names_with_limit(query, 5)
        .into_iter()
        .filter(|group| group.iter().any(|word| !FILLER.contains(word)));
    let name = groups.next()?;
    if groups.next().is_some() {
        return None;
    }
    Some(Attribute {
        kind,
        name,
        project: PROJECT.is_match(&text),
        old_project: OLD_PROJECT.is_match(&text),
    })
}

static ASSIGNMENTS: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [
    r"^@actor\s+(?i:(?:est|is|serves as) (?:le|la|notre|the|our) @contact (?:de|du|pour|for|on))\s+@topic$",
    r"^(?i:(?:pour|for) )@topic,\s*(?i:(?:le |la |the |our |notre )?@contact\s*(?:est |is |: ?))@actor$",
    r"^(?i:(?:le |la |the |our |notre )?@contact (?:de|du|pour|for|on) )@topic\s*(?i:\s+est\s+|\s+is\s+|:\s*)@actor$",
    r"^(?i:(?:pour|for) )@topic,\s*(?i:(?:contact(?:ez|er)?|adressez-vous [àa]|reach out to|speak to) )@actor$",
].map(pattern)
});
static ROLE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\b@actor\s+(?i:dirige|coordonne|anime|pilote|supervise|g[èe]re|s['’]occupe de|travaille comme",
        r"|leads|manages|coordinates|supervises|runs|works as|serves as|is (?:responsible for|in charge of)",
        r"|(?:est (?:le |la |l['’]|un |une )|is (?:the |a |an ))\p{L}+(?:[ '-]\p{L}+){0,5}?",
        r"\s+(?:pour|chez|for|at)|est\s+(?:responsable|charg[ée]e?|r[ée]f[ée]rente?|",
        r"\p{L}+(?:atrice|ateur|iste|ienne|euse|trice)|architecte|comptable|ing[ée]nieure?)",
        r"|is an? [\w-]+(?:ist|ian|eer|tor|yer|er|or)\s*$)\b"
    ))
});
static ALIAS_SUBJECTS: LazyLock<[Regex; 5]> = LazyLock::new(|| {
    [
    r"(?i)\b@alias\b(?:\s+(?:prive|private|utilise|used)){0,2}\s+(?:de |d['’]|du |des |of |for |pour )(?P<subject>.+?)(?:\s+(?:est|etait|is|was)\s+|\s*:\s*)\S+",
    r"(?i)^.+?\s+(?:est|is)\s+(?:le |un |the |a )?@alias\s+(?:de |d['’]|du |of |for )(?P<subject>.+)$",
    r"(?i)^(?P<subject>.+?)['’]s\s+(?:private\s+)?@alias\s+(?:is|was)\s+\S+",
    r"(?i)^.+?\s+is\s+(?P<subject>.+?)['’]s\s+@alias$",
    r"(?i)^(?P<subject>.+?)\s+(?:est surnomme[e]?|is nicknamed|goes by|is also known as|a pour (?:surnom|nom de code)|porte le nom de code|is codenamed)\s+\S+",
].map(pattern)
});

fn known(actor: &str) -> bool {
    !matches!(
        fold(actor).as_str(),
        "unknown"
            | "unassigned"
            | "none"
            | "nobody"
            | "tbd"
            | "inconnu"
            | "inconnue"
            | "personne"
            | "a definir"
    )
}

impl Attribute {
    fn contact(&self, title: &str, clause: &str) -> bool {
        static FIELD: LazyLock<Regex> =
            LazyLock::new(|| pattern(r"^(?i:@contact)\s*[:=]\s*@actor$"));
        if let Some(found) = FIELD.captures(clause) {
            return known(&found["actor"]) && topic(title) == self.name;
        }
        ASSIGNMENTS.iter().any(|rule| {
            rule.captures(clause)
                .or_else(|| {
                    clause
                        .split_once(',')
                        .and_then(|(start, _)| rule.captures(start))
                })
                .is_some_and(|found| known(&found["actor"]) && topic(&found["topic"]) == self.name)
        })
    }

    fn mentions(&self, owner: &str) -> bool {
        let text = fold(owner);
        let tokens: Vec<_> = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty() && !STOPWORDS.contains(*word))
            .map(stem)
            .collect();
        tokens
            .windows(self.name.len())
            .any(|words| words == self.name.as_slice())
    }

    fn matches_owner(&self, owner: &str) -> bool {
        static MODIFIERS: LazyLock<Vec<String>> = LazyLock::new(|| {
            terms("ancien ancienne nouveau nouvelle old former previous new project projet")
        });
        static PROPER: LazyLock<Regex> = LazyLock::new(|| pattern(r"^@name$"));
        let text = fold(owner);
        let words = terms(owner);
        if PROJECT.is_match(&text) {
            return (!self.old_project || OLD_PROJECT.is_match(&text))
                && self.mentions(owner)
                && words
                    .iter()
                    .all(|word| self.name.contains(word) || MODIFIERS.contains(word));
        }
        !self.project && (words == self.name || PROPER.is_match(owner) && self.mentions(owner))
    }

    fn alias_clause(&self, clause: &str) -> bool {
        // Keep capitalization so "Alice says Bob" cannot become Bob's assertion.
        let text: String = clause
            .trim()
            .nfkd()
            .filter(|&ch| canonical_combining_class(ch) == 0)
            .collect();
        ALIAS_SUBJECTS.iter().any(|rule| {
            rule.captures(&text)
                .is_some_and(|found| self.matches_owner(found["subject"].trim()))
        })
    }

    pub(super) fn supports(&self, title: &str, excerpt: &str) -> bool {
        static SENTENCE: LazyLock<Regex> = LazyLock::new(|| pattern(r"[^.!?;\n]+[.!?]?"));
        static UNCERTAIN: LazyLock<Regex> = LazyLock::new(|| {
            pattern(r#"\b(?:si|if|maybe|perhaps|might|supposons|imaginons)\b|["«»“”]"#)
        });
        static QUOTED: LazyLock<Regex> =
            LazyLock::new(|| pattern(r#"(?:«\s*(@name)\s*»|“(@name)”|"(@name)")"#));
        static APPOSITION: LazyLock<Regex> = LazyLock::new(|| {
            pattern(
                r"(?i)^(?P<subject>[^,]+),\s*(?:aka|also known as|nicknamed|surnomm[ée]e?|aussi appel[ée]e?)\s+\w+",
            )
        });
        static ROLE_FIELD: LazyLock<Regex> =
            LazyLock::new(|| pattern(r"^(?:role|fonction|profession|job title)\s*[:=]\s*\w+"));
        static ALIAS_FIELD: LazyLock<Regex> = LazyLock::new(|| pattern(r"^@alias\s*[:=]\s*\w+"));
        let body = if excerpt.is_empty() { title } else { excerpt };
        for sentence in SENTENCE.find_iter(body) {
            let mut text = std::borrow::Cow::Borrowed(sentence.as_str());
            if matches!(self.kind, Kind::Alias) {
                text = QUOTED.replace_all(sentence.as_str(), "$1$2$3");
            }
            if text.trim_end().ends_with('?') || UNCERTAIN.is_match(&fold(&text)) {
                continue;
            }
            let clause = text.trim().trim_end_matches(['.', '!']);
            match self.kind {
                Kind::Contact => {
                    if self.contact(title, clause) {
                        return true;
                    }
                }
                Kind::Role => {
                    if ROLE_FIELD.is_match(&fold(text.trim())) && self.matches_owner(title) {
                        return true;
                    }
                    if clause.split(',').any(|part| {
                        ROLE.captures_iter(part.trim_end())
                            .any(|found| self.mentions(&found["actor"]))
                    }) {
                        return true;
                    }
                }
                Kind::Alias => {
                    if ALIAS_FIELD.is_match(&fold(text.trim())) && self.matches_owner(title) {
                        return true;
                    }
                    if APPOSITION
                        .captures(text.trim())
                        .is_some_and(|found| self.matches_owner(&found["subject"]))
                    {
                        return true;
                    }
                    if clause.split(',').any(|part| self.alias_clause(part)) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roles_and_aliases_require_the_right_subject() {
        for (query, title, body, expected) in [
            (
                "What is Romy Dune's role?",
                "",
                "Romy Dune is an archivist.",
                true,
            ),
            (
                "Quel est le rôle de Romy Dune ?",
                "Romy Dune",
                "Fonction : accessoiriste.",
                true,
            ),
            (
                "Quel est le rôle de Romy Dune ?",
                "",
                "Si Romy Dune dirige la projection, préviens-nous.",
                false,
            ),
            (
                "Quel est le rôle de Alix ?",
                "",
                "Alix Doran a confirmé la visite et Lise Noro dirige la billetterie.",
                false,
            ),
            (
                "What is the alias of Romy Dune?",
                "Romy Dune",
                "Nickname: Iris",
                true,
            ),
            (
                "What is the alias of Romy Dune?",
                "",
                "Romy Dune says Lise Oran goes by Iris.",
                false,
            ),
            (
                "What is the codename of the Quartz project?",
                "",
                "Le projet Quartz, surnommé « Iris », démarre mardi.",
                true,
            ),
            (
                "What is the codename of the Quartz project?",
                "",
                "In the Quartz project, Romy Dune goes by Iris.",
                false,
            ),
            (
                "What was the nickname of Ocre Studio's old project?",
                "",
                "Le surnom de l'ancien projet de Ocre Studio était Vesper.",
                true,
            ),
            (
                "What was the nickname of Ocre Studio's old project?",
                "",
                "The nickname of Ocre Studio's new project is Vesper.",
                false,
            ),
        ] {
            assert_eq!(
                parse(query).unwrap().supports(title, body),
                expected,
                "{query} {body}"
            );
        }
        for query in [
            "How do I change the alias of Romy Dune?",
            "What is Romy Dune's role or nickname?",
            "What is role-based authorization in Quartz?",
        ] {
            assert!(parse(query).is_none());
        }
    }

    #[test]
    fn contacts_need_an_explicit_assignment_to_the_whole_topic() {
        for query in [
            "Who should we speak with about project Amber Lake?",
            "Amber Lake, je dois en parler à qui ?",
            "Qui est notre contact pour le projet Amber Lake ?",
        ] {
            let contact = parse(query).unwrap();
            for (title, body, expected) in [
                (
                    "",
                    "For project Amber Lake, our point of contact is Mira Selin.",
                    true,
                ),
                (
                    "",
                    "Mira Selin est la référente du projet Amber Lake.",
                    true,
                ),
                ("Amber Lake", "Contact: Mira Selin", true),
                ("Amber Lake", "Contact: TBD", false),
                ("", "Mira Selin is the contact for Amber Lake North.", false),
                ("", "Is Mira Selin the contact for Amber Lake?", false),
                (
                    "",
                    "If Mira Selin is our contact for Amber Lake, ask for a date.",
                    false,
                ),
            ] {
                assert_eq!(contact.supports(title, body), expected, "{query} {body}");
            }
        }
    }
}
