//! Project the admitted bootstrap Skill using the ordinary deferred catalogue.
//! The caller owns live Agent authorization and compares the sealed package
//! witness before using this pure projection. There are no external effects.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    GuideProjection, LOAD, READ, Skill, SkillCatalog, guide_heading, guide_line_separator,
    guide_whitespace, project_guide,
};

const ID: &str = "galaris";
const FILE: &str = "SKILL.md";
const MAX_RECEIPT_BYTES: usize = 2 * 1024 * 1024;
const MAX_REPORTED_HEADINGS: usize = 200;

pub struct Projection(SkillCatalog);

#[derive(Debug, Eq, PartialEq)]
pub struct Receipt {
    pub content: String,
    pub success: bool,
}

impl Receipt {
    fn error(error: &str) -> Self {
        Self {
            content: json!({"status":"error","error":error}).to_string(),
            success: false,
        }
    }

    fn text(text: &str) -> Result<Self, &'static str> {
        let content = serde_json::to_string(text).map_err(|_| "invalid Skill receipt text")?;
        if content.len() > MAX_RECEIPT_BYTES {
            return Ok(Self::error("Read a smaller section of this skill."));
        }
        Ok(Self {
            content,
            success: true,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Load {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    id: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    section: String,
}

impl Projection {
    pub fn new(description: &str) -> Result<Self, &'static str> {
        if description.trim().is_empty() {
            return Err("missing Galaris Skill description");
        }
        let catalogue = SkillCatalog::new(
            vec![Skill {
                id: ID.to_owned(),
                description: description.to_owned(),
                guide: None,
                legacy_reader: None,
            }],
            &[],
        )?;
        Ok(Self(catalogue))
    }

    pub fn instructions(&self, base: &str) -> String {
        self.0.instructions(base)
    }

    pub fn tools(&self) -> Vec<Value> {
        self.0.tools(&[])
    }

    /// The inputs must come from the already revalidated, bound package.
    /// Successful loads update only the ephemeral catalogue for this round.
    pub fn invoke(
        &mut self,
        markdown: &str,
        byte_size: u64,
        name: &str,
        args: &Value,
    ) -> Result<Receipt, &'static str> {
        let active = self.0.active().any(|id| id == ID);
        match name {
            LOAD => {
                let Ok(Load { id }) = serde_json::from_value(args.clone()) else {
                    return Ok(Receipt::error(
                        "Use an exact skill ID from the current catalogue.",
                    ));
                };
                if id != ID || active {
                    return Ok(Receipt::error(
                        "Use an exact skill ID from the current catalogue.",
                    ));
                }
                let guide = project_guide(&GuideProjection {
                    code: ID.into(),
                    id,
                    instructions: markdown.to_owned(),
                    legacy_galaris: false,
                });
                let receipt = Receipt::text(&guide)?;
                if receipt.success {
                    self.0.load(args, &receipt.content)?;
                }
                Ok(receipt)
            }
            READ => {
                let Ok(Read { id, path, section }) = serde_json::from_value(args.clone()) else {
                    return Ok(Receipt::error(
                        "Use an exact loaded skill ID and text resource arguments.",
                    ));
                };
                if id != ID || !active {
                    return Ok(Receipt::error(
                        "Use an exact loaded skill ID from the current catalogue.",
                    ));
                }
                resource(markdown, byte_size, &path, &section)
            }
            _ => Ok(Receipt::error("Use only a declared Skill tool.")),
        }
    }
}

fn resource(markdown: &str, size: u64, path: &str, section: &str) -> Result<Receipt, &'static str> {
    let path = path.trim_matches(guide_whitespace);
    let section = section.trim_matches(guide_whitespace);
    if path.is_empty() && section.is_empty() {
        return Receipt::text(&format!("- {FILE} ({size} bytes, text)"));
    }
    // Normalize familiar relative spelling, but never open a path from
    // arguments. This profile receives only the verified packaged descriptor.
    if !path.is_empty() {
        let mut parts = path.split('/').filter(|part| !matches!(*part, "" | "."));
        if path.starts_with('/') || parts.next() != Some(FILE) || parts.next().is_some() {
            return Ok(Receipt::error(
                "Use the exact available Skill resource path: SKILL.md.",
            ));
        }
    }
    if section.is_empty() {
        return Receipt::text(markdown);
    }
    let wanted = guide_heading(section)
        .map_or(section, |(_, title)| title)
        .to_lowercase();
    let mut selected = Vec::new();
    let mut titles = Vec::new();
    let mut chosen = None;
    for line in markdown.split_terminator(guide_line_separator) {
        if let Some((level, title)) = guide_heading(line) {
            if let Some(parent) = chosen {
                if level <= parent {
                    break;
                }
            } else if title.to_lowercase() == wanted {
                chosen = Some(level);
            } else if titles.len() < MAX_REPORTED_HEADINGS {
                titles.push(title);
            }
        }
        if chosen.is_some() {
            selected.push(line);
        }
    }
    if chosen.is_none() {
        return Ok(Receipt::error(&format!(
            "Section not found. Copy an available heading exactly. Available headings: {}",
            titles.join(", ")
        )));
    }
    let text = selected.join("\n");
    Receipt::text(&format!("{}\n", text.trim_end_matches(guide_whitespace)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_capability_opens_and_uses_its_packaged_reader() {
        let body = "# Overview\nUnrelated.\n\n## Choose a capability\nUse the mounted catalogue.\n### Files\nRead only what was selected.\n\n## Another heading\nDo not include this.\n";
        let size = body.len() as u64;
        let mut projection = Projection::new("Synthetic package description").unwrap();
        assert_eq!(
            projection
                .tools()
                .iter()
                .map(|tool| tool["name"].as_str())
                .collect::<Vec<_>>(),
            [Some(LOAD)]
        );
        let before = projection.instructions("Original");
        assert!(before.contains("galaris: Synthetic package description"));
        assert!(!before.contains("Unrelated."));
        for (tool, args) in [
            (READ, json!({"id":"galaris","path":"SKILL.md"})),
            (LOAD, json!({"id":"other"})),
            ("run_script", json!({"id":"galaris"})),
        ] {
            assert!(!projection.invoke(body, size, tool, &args).unwrap().success);
        }
        let loaded = projection
            .invoke(body, size, LOAD, &json!({"id":"galaris"}))
            .unwrap();
        assert!(loaded.success);
        assert!(
            projection
                .instructions("Original")
                .contains("Use the mounted catalogue.")
        );
        assert_eq!(
            projection
                .tools()
                .iter()
                .map(|tool| tool["name"].as_str())
                .collect::<Vec<_>>(),
            [Some(READ)]
        );
        assert!(
            !projection
                .invoke(body, size, LOAD, &json!({"id":"galaris"}))
                .unwrap()
                .success
        );
        let inventory = projection
            .invoke(body, size, READ, &json!({"id":"galaris"}))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<String>(&inventory.content).unwrap(),
            format!("- SKILL.md ({size} bytes, text)")
        );
        let section = projection
            .invoke(
                body,
                size,
                READ,
                &json!({"id":"galaris","path":"./SKILL.md","section":"## choose a Capability"}),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<String>(&section.content).unwrap(),
            "## Choose a capability\nUse the mounted catalogue.\n### Files\nRead only what was selected.\n"
        );
        for bad in [
            json!({"id":"galaris","path":"other.md"}),
            json!({"id":"galaris","section":null}),
            json!({"id":"galaris","section":"No such heading"}),
            json!({"id":"other","path":"SKILL.md"}),
        ] {
            assert!(!projection.invoke(body, size, READ, &bad).unwrap().success);
        }
    }

    #[test]
    fn a_long_guide_is_indexed_after_load_instead_of_always_injected() {
        let body = format!(
            "# Large guide\n## Pick only this section\n{}",
            "Do not repeat a long payload.\n".repeat(900)
        );
        let mut projection = Projection::new("Bound large guide").unwrap();
        let reply = projection
            .invoke(&body, body.len() as u64, LOAD, &json!({"id":"galaris"}))
            .unwrap();
        assert!(reply.success);
        let text = projection.instructions("Initial");
        assert!(text.contains("Pick only this section"));
        assert!(text.contains("intentionally kept out"));
        assert!(!text.contains("Do not repeat a long payload."));
        let selected = projection
            .invoke(
                &body,
                body.len() as u64,
                READ,
                &json!({"id":"galaris","section":"Pick only this section"}),
            )
            .unwrap();
        assert!(selected.success && selected.content.contains("Do not repeat a long payload."));
    }
}
