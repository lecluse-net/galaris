//! Project the run's authorized skills into model instructions and tool schemas.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

#[path = "bootstrap_chat_skill.rs"]
pub mod bootstrap_chat_skill;
#[path = "bootstrap_chat_catalogue.rs"]
pub mod bootstrap_chat_catalogue;

pub(crate) const LOAD: &str = "load_capability";
pub(crate) const READ: &str = "read_skill_file";
pub(crate) const LEGACY_READ: &str = "skill_galaris_read_file";

const MAX_INLINE_GUIDE_CHARS: usize = 12_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GuideProjection {
    code: String,
    id: String,
    instructions: String,
    #[serde(default)]
    legacy_galaris: bool,
}

fn guide_whitespace(c: char) -> bool {
    // Keep the Python projection's str.strip semantics for saved receipts.
    c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}')
}

fn guide_line_separator(c: char) -> bool {
    // Empty lines caused by splitting CRLF twice do not contribute headings.
    matches!(
        c,
        '\n' | '\r' | '\u{000b}' | '\u{000c}' | '\u{001c}'
            ..='\u{001e}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

fn guide_heading(line: &str) -> Option<(usize, &str)> {
    let line = line.trim_start_matches(guide_whitespace);
    let heading = line.trim_start_matches('#');
    let level = line.len() - heading.len();
    if !(1..=6).contains(&level) {
        return None;
    }
    let title = heading
        .strip_prefix(' ')?
        .trim_end_matches([' ', '#'])
        .trim_matches(guide_whitespace);
    Some((level, title))
}

fn project_guide(guide: &GuideProjection) -> String {
    let (reader, selector) = if guide.legacy_galaris {
        (LEGACY_READ, String::new())
    } else {
        (READ, format!("`id=\"{}\"` and ", guide.id))
    };
    project_guide_with_reader(&guide.code, &guide.instructions, reader, &selector)
}

fn project_guide_with_reader(code: &str, body: &str, reader: &str, selector: &str) -> String {
    let resource_guide = format!(
        "## Internal harness resources\n\n\
         The primary guide is `SKILL.md`. Use `{reader}` with {selector}`path=\"SKILL.md\"` \
         and an exact `section` when the guide section is known. A section without a path \
         reads `SKILL.md`; omit both to list the package's actual files; \
         never guess or synthesize a resource filename. \
         Copy path and section values verbatim from the values shown here; never translate \
         or paraphrase a heading. For Markdown, pass `section` to read only one named \
         heading and its subsections; leading `#` markers are optional. \
         Binary resources can be listed but are not inserted into the model context."
    );
    let length = body.chars().count();
    if length <= MAX_INLINE_GUIDE_CHARS {
        return format!(
            "{}\n\n{resource_guide}",
            body.trim_end_matches(guide_whitespace)
        );
    }
    let headings = body
        .split(guide_line_separator)
        .filter_map(guide_heading)
        .filter(|(level, _)| *level <= 2)
        .map(|(_, title)| format!("- {title}"))
        .collect::<Vec<_>>()
        .join("\n");
    let index = if headings.is_empty() {
        "- SKILL.md (no headings detected)"
    } else {
        &headings
    };
    format!(
        "# {code} capability\n\n\
         The complete guide is intentionally kept out of the recurring model context because \
         it is large ({length} characters). Read only the section needed for the \
         current task; do not request the complete SKILL.md unless no targeted section can \
         answer the question. The capability's tools remain available after loading.\n\n\
         ## Guide sections\n\n{index}\n\n{resource_guide}"
    )
}

/// Render already-authorized package text without reading any files.
pub fn run_guide(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let guide: GuideProjection =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid skill guide projection")?;
    if guide.legacy_galaris && (guide.code != "galaris" || guide.id != "galaris") {
        return Err("invalid legacy Galaris skill guide");
    }
    send(output, json!(project_guide(&guide)))
}

#[derive(Deserialize)]
pub(crate) struct Skill {
    id: String,
    description: String,
    guide: Option<String>,
    legacy_reader: Option<Value>,
}

struct LegacyGalaris {
    description: String,
    reader: Value,
}

#[derive(Default)]
pub(crate) struct SkillCatalog {
    deferred: BTreeMap<String, String>,
    loaded: BTreeMap<String, String>,
    legacy_galaris: Option<LegacyGalaris>,
}

impl SkillCatalog {
    pub(crate) fn new(skills: Vec<Skill>, base: &[Value]) -> Result<Self, &'static str> {
        if !skills.is_empty()
            && base
                .iter()
                .any(|tool| matches!(tool["name"].as_str(), Some(LOAD | READ)))
        {
            return Err("a mounted tool collides with the skill catalogue");
        }
        let mut catalogue = Self::default();
        let mut ids = BTreeSet::new();
        let single = skills.len() == 1;
        for skill in skills {
            if skill.id.is_empty() || !ids.insert(skill.id.clone()) {
                return Err("invalid skill identity in the admitted catalogue");
            }
            if let Some(reader) = skill.legacy_reader {
                if !single || skill.id != "galaris" || skill.guide.is_some()
                    || reader["name"] != LEGACY_READ || reader["type"] != "function" || reader["strict"] != false
                    || base.iter().any(|tool| tool["name"] == LEGACY_READ)
                {
                    return Err("invalid legacy Galaris capability catalogue");
                }
                catalogue.legacy_galaris = Some(LegacyGalaris {
                    description: skill.description.clone(),
                    reader,
                });
            }
            if let Some(guide) = skill.guide {
                catalogue.loaded.insert(skill.id, guide);
            } else {
                catalogue.deferred.insert(skill.id, skill.description);
            }
        }
        Ok(catalogue)
    }

    pub(crate) fn active(&self) -> impl Iterator<Item = &String> {
        self.loaded.keys()
    }

    pub(crate) fn is_legacy(&self) -> bool {
        self.legacy_galaris.is_some()
    }

    pub(crate) fn legacy_reader(&self) -> Option<&Value> {
        self.legacy_galaris.as_ref().map(|legacy| &legacy.reader)
    }

    pub(crate) fn tools(&self, base: &[Value]) -> Vec<Value> {
        if let Some(reader) = self.legacy_reader() {
            let mut tools = vec![legacy_loader_definition()];
            tools.extend_from_slice(base);
            if self.loaded.contains_key("galaris") {
                tools.push(reader.clone());
            }
            return tools;
        }
        let mut tools = base.to_vec();
        if !self.deferred.is_empty() {
            tools.push(definition(
                LOAD,
                "Load a deferred Galaris skill by its exact ID from the catalogue.",
                self.deferred.keys(),
            ));
        }
        if !self.loaded.is_empty() {
            tools.push(definition(
                READ,
                "List package files or read a text resource of a loaded Galaris skill.",
                self.loaded.keys(),
            ));
        }
        tools
    }

    pub(crate) fn instructions(&self, base: &str) -> String {
        if let Some(legacy) = &self.legacy_galaris {
            return format!(
                "{base}\n\n<context id=\"capability:deferred_capabilities\">\n\
                 The following capabilities are deferred and can be loaded using the `load_capability` tool. \
                 A capability's tools stay hidden until it is loaded:\n- galaris: {}\n</context>\n\
                 A later <context> element with the same id replaces the earlier one and stays in effect until replaced again.",
                legacy.description,
            );
        }
        let mut instructions = base.to_owned();
        if !self.deferred.is_empty() {
            instructions.push_str(
                "\n\n## Deferred Galaris skills\n\nUse load_capability by exact ID when the described method applies. \
                 Use supplied facts directly for simple answers. Loading a guide grants no additional permissions.",
            );
            for (id, description) in &self.deferred {
                instructions.push_str(&format!("\n- {id}: {description}"));
            }
        }
        if !self.loaded.is_empty() {
            instructions.push_str("\n\n## Loaded Galaris skills\n");
            for (id, guide) in &self.loaded {
                instructions.push_str(&format!("\n### {id}\n\n{guide}\n"));
            }
        }
        instructions
    }

    pub(crate) fn load(&mut self, arguments: &Value, content: &str) -> Result<(), &'static str> {
        let id = arguments["id"]
            .as_str()
            .ok_or("missing loaded skill identity")?;
        if !self.deferred.contains_key(id) && !self.loaded.contains_key(id) {
            return Err("loaded skill was outside the admitted catalogue");
        }
        let guide: String =
            serde_json::from_str(content).map_err(|_| "invalid loaded skill guide")?;
        self.deferred.remove(id);
        self.loaded.insert(id.to_owned(), guide);
        Ok(())
    }
}

fn legacy_loader_definition() -> Value {
    json!({
        "name": LOAD, "type": "function", "strict": true,
        "description": "Load a listed capability whenever it is plausibly relevant to the task. Loading makes the capability instructions and any tools it provides available.",
        "parameters": {
            "description": "Typed arguments for a `load_capability` tool call.",
            "properties": {"id": {"description": "The id of the capability to load.", "type": "string"}},
            "required": ["id"], "type": "object", "additionalProperties": false,
        },
    })
}

fn definition<'a>(name: &str, description: &str, ids: impl Iterator<Item = &'a String>) -> Value {
    let mut properties = json!({"id":{"type":"string","enum":ids.collect::<Vec<_>>()}});
    if name == READ {
        properties["path"] = json!({"type":"string","description":"Exact relative text file path. Omit path and section to list files."});
        properties["section"] = json!({"type":"string","description":"Exact Markdown heading. Without a path, reads a section of SKILL.md."});
    }
    json!({"type":"function","name":name,"description":description,
           "parameters":{"type":"object","properties":properties,"required":["id"],"additionalProperties":false}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_guide(instructions: &str) -> String {
        let frame = json!({"code":"manual", "id":"personal-manual", "instructions":instructions});
        let mut input = std::io::Cursor::new(format!("{frame}\n"));
        let mut output = Vec::new();
        run_guide(&mut input, &mut output).unwrap();
        serde_json::from_slice(&output).unwrap()
    }

    #[test]
    fn short_guide_preserves_the_exact_saved_instruction_format() {
        let rendered = render_guide("# Mode d’emploi\n\nÀ lire. \t\u{001f}");
        assert_eq!(
            rendered,
            "# Mode d’emploi\n\nÀ lire.\n\n## Internal harness resources\n\n\
             The primary guide is `SKILL.md`. Use `read_skill_file` with `id=\"personal-manual\"` and `path=\"SKILL.md\"` \
             and an exact `section` when the guide section is known. A section without a path \
             reads `SKILL.md`; omit both to list the package's actual files; \
             never guess or synthesize a resource filename. \
             Copy path and section values verbatim from the values shown here; never translate \
             or paraphrase a heading. For Markdown, pass `section` to read only one named \
             heading and its subsections; leading `#` markers are optional. \
             Binary resources can be listed but are not inserted into the model context."
        );
    }

    #[test]
    fn long_guide_indexes_top_level_headings_without_repeating_the_body() {
        let body = "秘密".repeat(6_001);
        let instructions = format!(
            "\u{001f}# Évaluation ##\r\n\r\n{body}\u{2028} ## Étapes ###\u{0085}### Détail"
        );
        let rendered = render_guide(&instructions);
        assert!(rendered.starts_with("# manual capability\n\n"));
        assert!(rendered.contains(&format!(
            "it is large ({} characters)",
            instructions.chars().count()
        )));
        assert!(rendered.contains(
            "## Guide sections\n\n- Évaluation\n- Étapes\n\n## Internal harness resources"
        ));
        assert!(!rendered.contains("秘密"));
        assert!(!rendered.contains("Détail"));
        assert!(render_guide(&"🧪".repeat(12_000)).starts_with("🧪🧪"));
        assert!(render_guide(&"🧪".repeat(12_001)).contains("- SKILL.md (no headings detected)"));
    }

    #[test]
    fn skill_readers_follow_eager_and_deferred_admission() {
        let mut catalogue = SkillCatalog::new(
            vec![
                Skill {
                    id: "summary".into(),
                    description: "Summarize".into(),
                    guide: Some("Eager text".into()),
                    legacy_reader: None,
                },
                Skill {
                    id: "manual".into(),
                    description: "Find a section".into(),
                    guide: None,
                    legacy_reader: None,
                },
            ],
            &[],
        )
        .unwrap();
        let tools = catalogue.tools(&[]);
        assert_eq!(
            tools[0]["parameters"]["properties"]["id"]["enum"],
            json!(["manual"])
        );
        assert_eq!(
            tools[1]["parameters"]["properties"]["id"]["enum"],
            json!(["summary"])
        );
        assert!(!catalogue.instructions("Base").contains("Deferred body"));
        assert!(
            catalogue
                .load(&json!({"id":"unknown"}), r#""Secret""#)
                .is_err()
        );
        catalogue
            .load(&json!({"id":"manual"}), r#""Deferred body""#)
            .unwrap();
        let tools = catalogue.tools(&[]);
        assert_eq!(tools.len(), 1);
        assert_eq!(
            tools[0]["parameters"]["properties"]["id"]["enum"],
            json!(["manual", "summary"])
        );
        assert!(catalogue.instructions("Base").contains("Deferred body"));
    }
}
