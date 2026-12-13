//! Evidence for a requested fact in one title and passage. The federated
//! ranker only needs to know whether at least one requested facet is present.
use regex::Regex;
use std::sync::LazyLock;

use super::{STOPWORDS, fold, identity, names, query_terms, stem, storage, terms};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Access,
    Location,
    Duration,
    Quantity,
    Scope,
    Procedure,
    Requirement,
    Decision,
    Format,
}

impl Kind {
    fn factual(self) -> bool {
        matches!(self, Self::Quantity | Self::Duration | Self::Scope)
    }
}

struct Rule {
    kind: Kind,
    question: Regex,
    passage: Regex,
}

fn rule(kind: Kind, question: &str, passage: &str) -> Rule {
    let bounded = |s: &str| Regex::new(&format!(r"\b(?:{s})\b")).unwrap();
    Rule {
        kind,
        question: bounded(question),
        passage: bounded(passage),
    }
}

static RULES: LazyLock<[Rule; 9]> = LazyLock::new(|| {
    use Kind::*;
    let number = concat!(
        r"(?:\d+(?:[.,]\d+)?|deux|trois|quatre|cinq|six|sept|huit|neuf|dix|douze|vingt|trente|",
        r"quarante|cinquante|cent|two|three|four|five|seven|eight|nine|ten|twelve|twenty|thirty|forty|fifty|hundred)"
    );
    let unit = r"(?:s|sec|secondes?|seconds?|min|minutes?|h|heures?|hours?|jours?|days?|semaines?|weeks?|mois|months?|ans?|years?)";
    let access = r"code d['’](?:entree|acces)|digicode|(?:door|entry|access) code|passcode";
    [
        rule(
            Access,
            access,
            &format!(
                r"{access}|keypad|clavier numerique|(?:porte|door|entree|entrance)\s*[:#–-]?\s*\d{{3,10}}|(?:composez|tapez|saisissez|dial|type|key in)\s+\d{{3,10}}"
            ),
        ),
        rule(
            Location,
            concat!(
                r"lieu|point de (?:rencontre|rendez-vous)|ou (?:se retrouve|nous retrouvons)|se retrouve ou",
                r"|(?:agreed|meeting) location|meeting (?:point|place)|where (?:are|shall|should|do) we meet(?:ing)?"
            ),
            r"lieu|rencontre|rendez-vous|salle|pavillon|adresse|meeting (?:place|point)|location|venue|address|room",
        ),
        rule(
            Duration,
            r"duree|combien de temps|duration|how long (?:until|before|(?:will|would|do|does|did)\b.{0,65}\btake)",
            &format!(r"{number}\s*{unit}"),
        ),
        rule(
            Quantity,
            r"quantites?|combien de|quel nombre|how many|how much|what number|quantity|quantities",
            &format!(
                r"{number}[^\S\n]+(\pL{{2,}})|(?:quantite|quantity|nombre|count|total)\s*(?:[:=]|(?:est de|is))\s*{number}"
            ),
        ),
        rule(
            Scope,
            r"perimetre|scope|inclus(?:e?s?)?|ecart(?:e|es|ee|ees)|exclu(?:e?s?)?|include[ds]?|exclude[ds]?|rule[ds]? out",
            concat!(
                r"inclus(?:e?s?)?|exclu(?:e?s?)?|ecart(?:e|es|ee|ees)|admis(?:e)?|include[ds]|exclude[ds]|ruled out",
                r"|[,;]\s*(?:mais\s+)?pas\s+\w+|[,;]\s*(?:but\s+)?not\s+\w+|but not",
                r"|[,;][^.!?\n]{0,48}(?:ne |n['’])[^.!?\n]{0,35}\bpas",
                r"|[,;][^.!?\n]{0,48}\b(?:is|are|does|will|was)(?: not|n['’]t)",
                r"|[,;]\s*(?:only|seul(?:e?s?)?)\s+\w+|limited to|limite(?:e)? aux?"
            ),
        ),
        rule(
            Procedure,
            concat!(
                r"procedures?|mode operatoire|etapes|instructions?|steps|marche a suivre",
                r"|comment (?:reprendre|proceder|demarrer)|how (?:do|should|can) (?:we|i) (?:resume|proceed|start)"
            ),
            concat!(
                r"procedures?|etapes?|steps?|instructions?|mode operatoire|workflow|mode d['’]emploi",
                r"|[a-z]{2,}(?:er|ir|re)\b[^.!?\n]{0,110}\b(?:puis|ensuite)\s+[a-z]{2,}(?:er|ir|re)",
                r"|first\b.{1,140}\bthen|(?:,\s*|and\s+)then\s+[a-z]+"
            ),
        ),
        rule(
            Requirement,
            r"contraintes?|exigences?|requirements?|constraints?|preconditions?|prerequisites?|prerequis",
            concat!(
                r"contraintes?|exigences?|prerequis|preconditions?|prerequisites?|obligatoire|imperatif|requirements?",
                r"|constraints?|mandatory|requires?|required|must|(?:doit|doivent)\s+(?:etre\s+)?[a-z]{2,}(?:er|ir|re)"
            ),
        ),
        rule(
            Decision,
            r"decision|decide|decided|choix valide|approved choice",
            r"decisions?|decid(?:e|ed)|choix|retenu|agreed to|opted for|chose|chosen",
        ),
        rule(
            Format,
            concat!(
                r"(?:format|presenter|rediger)\b.{0,32}\b(?:message|retour|feedback)",
                r"|(?:message|retour|feedback)\b.{0,64}\bformat|communication (?:style|preferences?)"
            ),
            r"prefer(?:e|ence|ences|s|red)?|format|resume bref|brief summary",
        ),
    ]
});

pub(super) struct Detail(Lookup);

enum Lookup {
    Storage(storage::Lookup),
    Attribute(identity::Attribute),
    Person(Vec<String>),
    Facts(Facts),
}

struct Facts {
    rules: Vec<&'static Rule>,
    entities: Vec<Vec<String>>,
    subject: Vec<String>,
    topic: Vec<String>,
    counted: Option<String>,
    strict: bool,
}

pub(super) fn parse(query: &str) -> Option<Detail> {
    static RAW: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"["«»“”]|\bOR\b|(?:^|\s)-|://"#).unwrap());
    static PERSON: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"^(?i:(?:qui est|connais[- ]tu|tu connais|who is|do you know)\s+)",
        r"(\pL+(?:[- ]\pL+){1,3}?)(?i:(?:\s+(?:dans (?:notre|le) groupe|in (?:our|the) group))?)\s*[?!.]*$"
    )).unwrap()
    });
    static EXCLUSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:except|without|sans|not|pas|plutot|instead)\b").unwrap()
    });
    if query.is_empty() || RAW.is_match(query) {
        return None;
    }
    if let Some(value) = storage::parse(query) {
        return Some(Detail(Lookup::Storage(value)));
    }
    if let Some(found) = PERSON.captures(query.trim()) {
        let name = found[1].replace('-', " ");
        if name
            .split_whitespace()
            .all(|word| word.starts_with(char::is_uppercase))
            && let [group] = names(&name, true).as_slice()
            && group.len() >= 2
        {
            return Some(Detail(Lookup::Person(group.clone())));
        }
    }
    let text = fold(query);
    if EXCLUSION.is_match(&text) {
        return None;
    }
    let mut rules: Vec<_> = RULES
        .iter()
        .filter(|rule| {
            rule.question.find_iter(&text).any(|m| {
                // "combien de temps" asks about duration, never a count.
                rule.kind != Kind::Quantity
                    || m.as_str() != "combien de"
                    || !text[m.end()..].strip_prefix(" temps").is_some_and(|rest| {
                        !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                    })
            })
        })
        .collect();
    if rules.is_empty() {
        return identity::parse(query).map(|a| Detail(Lookup::Attribute(a)));
    }
    let access = rules.len() == 1 && rules[0].kind == Kind::Access;
    let subject = if access {
        let m = rules[0].question.find(&text)?;
        let after = &text[m.end()..];
        query_terms(
            if after.trim_matches([' ', '?', '.', '!', ',']).is_empty() {
                &text[..m.start()]
            } else {
                after
            },
        )
    } else {
        let remainder = rules.iter().fold(text.clone(), |value, rule| {
            rule.question.replace_all(&value, " ").into_owned()
        });
        query_terms(&remainder)
    };
    let entities: Vec<_> = names(&query.replace('-', " "), true)
        .into_iter()
        .take(2)
        .filter(|g| g.len() > 1 || g.iter().any(|token| subject.contains(token)))
        .collect();
    static COMPOUND: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:et|and|ou|or|mais|but)\b|;|[?!.]\s+\w").unwrap());
    let strict = access && entities.len() <= 1 && !COMPOUND.is_match(&query.to_lowercase());
    static TOPIC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\b(?:concernant|pour|regarding|about|for)\s+([^\n,;:!?.]{1,120})(?:[\n,;:!?.]|$)",
        )
        .unwrap()
    });
    static COUNTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:combien de|how many)\s+(\pL+)").unwrap());
    let topic = if rules.iter().any(|r| r.kind.factual()) {
        TOPIC
            .captures(&text)
            .map(|c| terms(&c[1]))
            .unwrap_or_default()
    } else {
        vec![]
    };
    let counted = COUNTED
        .captures(&text)
        .and_then(|c| terms(&c[1]).into_iter().next());
    if rules.iter().any(|r| r.kind == Kind::Procedure)
        && !rules.iter().any(|r| r.kind == Kind::Requirement)
    {
        rules.extend(RULES.iter().filter(|r| r.kind == Kind::Requirement));
    }
    Some(Detail(Lookup::Facts(Facts {
        rules,
        entities,
        subject,
        topic,
        counted,
        strict,
    })))
}

fn has_name(text: &str, groups: &[Vec<String>]) -> bool {
    // Keep repeated words in order, unlike the unique terms used for coverage.
    let tokens: Vec<_> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty() && !STOPWORDS.contains(*s))
        .map(stem)
        .collect();
    groups.iter().any(|g| {
        !g.is_empty()
            && tokens
                .windows(g.len())
                .any(|part| part.iter().copied().eq(g.iter().map(String::as_str)))
    })
}

impl Detail {
    pub(super) fn supports(&self, title: &str, excerpt: &str) -> bool {
        match &self.0 {
            Lookup::Attribute(a) => a.supports(title, excerpt),
            Lookup::Storage(s) => s.supports(title, excerpt),
            Lookup::Person(person) => has_name(
                &fold(&format!("{title}\n{excerpt}")),
                std::slice::from_ref(person),
            ),
            Lookup::Facts(facts) => facts.supports(title, excerpt),
        }
    }
}

impl Facts {
    fn same_subject(&self, text: &str) -> bool {
        if self.topic.is_empty() && !self.entities.is_empty() {
            return has_name(text, &self.entities);
        }
        let found = terms(text);
        if !self.topic.is_empty() {
            self.topic.iter().all(|word| found.contains(word))
        } else if self.strict {
            self.subject.iter().all(|word| found.contains(word))
        } else {
            self.subject.is_empty() || self.subject.iter().any(|word| found.contains(word))
        }
    }

    fn supports(&self, title: &str, excerpt: &str) -> bool {
        static SENTENCE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"[!?\n]+|\.(?:\s+|$)").unwrap());
        static CALENDAR: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
            r"\b\d{1,4}[-/:]\d{1,2}(?:[-/:]\d{1,4})?\b",
            r"|\b\d{1,2}\s+(?:janvier|fevrier|mars|avril|mai|juin|juillet|aout|septembre|octobre|novembre|decembre",
            r"|january|february|march|april|may|june|july|august|september|october|november|december)\b",
            r"|\b(?:a|at)\s+\d{1,2}\s*(?:h(?:\d{2})?|am|pm)\b"
        )).unwrap()
        });
        let passage = fold(&format!("{title}\n{excerpt}"));
        if !self.same_subject(&passage) {
            return false;
        }
        let heading = terms(title);
        let exact = !self.topic.is_empty()
            && heading.len() == self.topic.len()
            && self.topic.iter().all(|word| heading.contains(word));
        self.rules.iter().any(|rule| {
            if !rule.kind.factual() {
                return rule.passage.is_match(&passage);
            }
            SENTENCE.split(&passage).any(|sentence| {
                if !exact && !self.same_subject(sentence) {
                    return false;
                }
                if rule.kind == Kind::Scope {
                    return rule.passage.is_match(sentence);
                }
                let cleaned = CALENDAR.replace_all(sentence, " ");
                if rule.kind == Kind::Duration {
                    return rule.passage.is_match(&cleaned);
                }
                rule.passage.captures_iter(&cleaned).any(|m| {
                    let filler = m.get(1).is_some_and(|noun| {
                        matches!(
                            noun.as_str(),
                            "a" | "au"
                                | "de"
                                | "du"
                                | "des"
                                | "en"
                                | "et"
                                | "est"
                                | "pour"
                                | "par"
                                | "sur"
                                | "and"
                                | "at"
                                | "for"
                                | "from"
                                | "in"
                                | "is"
                                | "of"
                                | "on"
                                | "or"
                                | "to"
                                | "was"
                                | "with"
                        )
                    });
                    !filler
                        && self
                            .counted
                            .as_ref()
                            .is_none_or(|word| terms(&m[0]).contains(word))
                })
            })
        })
    }
}

#[cfg(test)]
#[test]
fn factual_evidence_binds_the_value_to_the_subject() {
    for (query, yes, no) in [
        (
            "Combien de temps pour le tissage satiné ?",
            "Tissage satiné : 45 min.",
            "Tissage satiné : 45 bobines.",
        ),
        (
            "Quelle quantité pour le vernis nacré ?",
            "Vernis nacré : 2,5 litres.",
            "Vernis nacré en attente. Le vernis mat utilise 30 flacons.",
        ),
        (
            "How many crates for the cobalt samples?",
            "Cobalt samples need five crates.",
            "Cobalt samples: 15 labels for the crates.",
        ),
        (
            "What did we include or rule out for the frosted lens?",
            "Frosted lens: brass, not zinc.",
            "The frosted lens is not ready.",
        ),
        (
            "Who is Romy Dune?",
            "Romy Dune arrived.",
            "Romy saw Iris Dune.",
        ),
        (
            "Quel est le code d’accès de la maison bleue ?",
            "Maison bleue : porte 4256.",
            "Maison jaune : porte 4256.",
        ),
        (
            "What are the steps for glazing?",
            "Glazing requires a dry plate.",
            "Glazing looks good.",
        ),
    ] {
        let detail = parse(query).unwrap();
        assert!(detail.supports("", yes), "{query}");
        assert!(!detail.supports("", no), "{query}");
    }
    let duration = parse("Combien de temps pour le tissage satiné ?").unwrap();
    assert!(duration.supports("Tissage satiné", "Trente minutes."));
    assert!(!duration.supports("Tissage satiné", "Le 13 janvier à 16h."));
    assert!(parse("quantity OR duration").is_none());
}
