//! Project the packaged Chat Skills as the historical Conversation harness did.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    LOAD, guide_heading, guide_line_separator, guide_whitespace, project_guide_with_reader,
};

const GUIDE: &str = "SKILL.md";
const MODEL_LOAD_RECEIPT: &str = "{}";
const MAX_RECEIPT_BYTES: usize = 2 * 1024 * 1024;
const MAX_PATH_HINT_CHARS: usize = 1_200;
const MAX_REPORTED_HEADINGS: usize = 200;
const READERS: [(&str, &str); 4] = [
    ("galaris", "skill_galaris_read_file"),
    ("galaris-knowledge", "skill_galaris_knowledge_read_file"),
    ("galaris-lab", "skill_galaris_lab_read_file"),
    (
        "galaris-plugin-development",
        "skill_galaris_plugin_development_read_file",
    ),
];

pub struct Manifest<'a> {
    pub id: &'a str,
    pub description: &'a str,
    pub eager: bool,
}

pub struct Resource<'a> {
    pub path: &'a str,
    pub text: &'a str,
    pub size: u64,
}

struct Package {
    description: String,
    definition: Value,
    guide: Option<String>,
}

pub struct Projection {
    packages: BTreeMap<&'static str, Package>,
    has_deferred: bool,
}

/// These names belong to the catalogue even while their schemas are hidden.
pub fn owns_tool(name: &str) -> bool {
    name == LOAD || READERS.iter().any(|(_, reader)| *reader == name)
}

#[derive(Debug, Eq, PartialEq)]
pub struct Receipt {
    pub content: String,
    pub success: bool,
    loaded: bool,
}

impl Receipt {
    fn error(error: &str) -> Self {
        Self {
            content: error.to_owned(),
            success: false,
            loaded: false,
        }
    }

    fn new(content: String, loaded: bool) -> Self {
        if content.len() > MAX_RECEIPT_BYTES {
            return Self::error("Read a smaller section of this skill.");
        }
        Self {
            content,
            success: true,
            loaded,
        }
    }

    /// Keep the full guide only in the authenticated receipt and in the
    /// loaded instructions; don't bill a second copy as a tool message.
    pub fn model_content(&self) -> &str {
        if self.loaded {
            MODEL_LOAD_RECEIPT
        } else {
            &self.content
        }
    }
}

#[derive(Deserialize)]
struct Load {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    #[serde(default)]
    path: String,
    #[serde(default)]
    section: String,
}

fn loader_definition() -> Value {
    json!({
        "type":"function", "name":LOAD,
        "description":"Load a listed capability whenever it is plausibly relevant to the task. Loading makes the capability instructions and any tools it provides available.",
        "parameters":{
            "description":"Typed arguments for a `load_capability` tool call.",
            "properties":{"id":{"description":"The id of the capability to load.","title":"Id","type":"string"}},
            "required":["id"],"title":"LoadCapabilityArgs","type":"object"
        }
    })
}

fn reader_definition(id: &str, name: &str, files: &[Resource<'_>]) -> Value {
    let catalogue = files
        .iter()
        .map(|file| file.path)
        .collect::<Vec<_>>()
        .join(", ");
    let hint = if catalogue.chars().count() <= MAX_PATH_HINT_CHARS {
        format!("Exact available resource paths: {catalogue}.")
    } else {
        "The resource catalogue is too large to embed here; call this tool with an empty path to list the exact paths before reading one.".into()
    };
    let description = format!(
        "List files from the loaded '{id}' skill when path and section are empty, or read one \
         text resource by its relative path. For Markdown, set section to an exact \
         heading to return only that section and its subsections; without path, read SKILL.md. \
         Copy exact path and heading values without translating or paraphrasing them. {hint}"
    );
    let mut seen = BTreeSet::new();
    let headings: Vec<_> = files
        .iter()
        .filter(|file| is_markdown(file.path))
        .flat_map(|file| file.text.split_terminator(guide_line_separator))
        .filter_map(|line| guide_heading(line).map(|(_, title)| title))
        .filter(|heading| seen.insert(*heading))
        .take(MAX_REPORTED_HEADINGS)
        .collect();
    let mut section = json!({"default":"","type":"string"});
    if !headings.is_empty() {
        section["enum"] = json!(std::iter::once("").chain(headings).collect::<Vec<_>>());
        section["description"] = json!(
            "Empty, or one exact Markdown heading from the loaded skill package. Never translate or paraphrase it."
        );
    }
    json!({"type":"function", "name":name, "description":description,
           "parameters":{"type":"object","additionalProperties":false,
             "properties":{"path":{"default":"","type":"string"},"section":section}}})
}

impl Projection {
    /// The caller passes only entries from the currently sealed Skill
    /// snapshot, never IDs or description text taken from model arguments.
    pub fn new<'a>(
        entries: impl IntoIterator<Item = Manifest<'a>>,
        mut lookup: impl FnMut(&str) -> Option<Vec<Resource<'a>>>,
    ) -> Result<Self, &'static str> {
        let mut packages = BTreeMap::new();
        let mut has_deferred = false;
        for manifest in entries {
            let (id, name) = READERS
                .into_iter()
                .find(|(id, _)| *id == manifest.id)
                .ok_or("unsupported bootstrap Skill declaration")?;
            if manifest.description.trim().is_empty() || packages.contains_key(id) {
                return Err("invalid mounted bootstrap Skill declaration");
            }
            let files = lookup(id).ok_or("admitted Skill package was not revalidated")?;
            let body = guide_text(&files)?;
            let guide = manifest
                .eager
                .then(|| project_guide_with_reader(id, body, name, ""));
            has_deferred |= !manifest.eager;
            packages.insert(
                id,
                Package {
                    description: manifest.description.to_owned(),
                    definition: reader_definition(id, name, &files),
                    guide,
                },
            );
        }
        Ok(Self {
            packages,
            has_deferred,
        })
    }

    pub fn instructions(&self, base: &str) -> String {
        let mut instructions = base.to_owned();
        for package in self.packages.values() {
            if let Some(guide) = &package.guide {
                instructions.push_str("\n\n");
                instructions.push_str(guide);
            }
        }
        if self.has_deferred {
            let mut deferred = self
                .packages
                .iter()
                .filter(|(_, package)| package.guide.is_none())
                .peekable();
            if deferred.peek().is_some() {
                instructions.push_str(
                    "\n\n<context id=\"capability:deferred_capabilities\">\n\
                     The following capabilities are deferred and can be loaded using the `load_capability` tool. \
                     A capability's tools stay hidden until it is loaded:",
                );
                for (id, package) in deferred {
                    use std::fmt::Write as _;
                    let _ = write!(instructions, "\n- {id}: {}", package.description);
                }
                instructions.push_str(
                    "\n</context>\n\
                     A later <context> element with the same id replaces the earlier one and stays in effect until replaced again.",
                );
            }
        }
        instructions
    }

    pub fn tools(&self) -> Vec<Value> {
        let mut tools = Vec::new();
        if self.has_deferred {
            tools.push(loader_definition());
        }
        tools.extend(
            self.packages
                .values()
                .filter(|package| package.guide.is_some())
                .map(|package| package.definition.clone()),
        );
        tools
    }

    /// The selector receives a known ID only after checking its admitted
    /// deferred or loaded state. It cannot grant permissions or discover new
    /// files. The caller must revalidate the package witness first.
    pub fn invoke<'a>(
        &mut self,
        name: &str,
        args: &Value,
        package_files: impl FnOnce(&str) -> Option<Vec<Resource<'a>>>,
    ) -> Result<Receipt, &'static str> {
        if name == LOAD {
            let Ok(Load { id }) = serde_json::from_value(args.clone()) else {
                return Ok(Receipt::error(
                    "Use an exact skill ID from the current catalogue.",
                ));
            };
            let Some(package) = self.packages.get_mut(id.as_str()) else {
                return Ok(Receipt::error(
                    "Use an exact capability ID from the current catalogue.",
                ));
            };
            if package.guide.is_some() {
                return Ok(Receipt::error(&format!(
                    "Capability '{id}' is already active. Use its existing instructions and any tools it provides; do not call `load_capability` for it again."
                )));
            }
            let files = package_files(&id).ok_or("admitted Skill package was not revalidated")?;
            let name = package.definition["name"]
                .as_str()
                .ok_or("invalid Skill reader")?;
            let guide = project_guide_with_reader(&id, guide_text(&files)?, name, "");
            let receipt = Receipt::new(json!({"instructions": guide}).to_string(), true);
            if receipt.success {
                package.guide = Some(guide);
            }
            return Ok(receipt);
        }
        if let Some((id, _)) = READERS.into_iter().find(|(_, reader)| *reader == name) {
            let Ok(Read { path, section }) = serde_json::from_value(args.clone()) else {
                return Ok(Receipt::error(
                    "Use the declared reader's text path and section arguments.",
                ));
            };
            if !self
                .packages
                .get(id)
                .is_some_and(|package| package.guide.is_some())
            {
                return Ok(Receipt::error(
                    "Use only a declared reader of a loaded Skill.",
                ));
            }
            let files = package_files(id).ok_or("admitted Skill package was not revalidated")?;
            return Ok(resource(&files, &path, &section));
        }
        Ok(Receipt::error("Use only a declared Skill tool."))
    }
}

fn guide_text<'a>(files: &[Resource<'a>]) -> Result<&'a str, &'static str> {
    files
        .iter()
        .find(|file| file.path == GUIDE)
        .map(|file| file.text)
        .ok_or("admitted Skill package lost its guide")
}

fn is_markdown(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
    })
}
fn relative(value: &str) -> Option<String> {
    if value.starts_with('/') || value.contains(['\\', '\0']) {
        return None;
    }
    let parts: Vec<_> = value
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect();
    if parts.is_empty() || parts.contains(&"..") {
        return None;
    }
    Some(parts.join("/"))
}

fn resource(files: &[Resource<'_>], path: &str, section: &str) -> Receipt {
    let path = path.trim_matches(guide_whitespace);
    let section = section.trim_matches(guide_whitespace);
    if path.is_empty() && section.is_empty() {
        return Receipt::new(
            files
                .iter()
                .map(|file| format!("- {} ({} bytes, text)", file.path, file.size))
                .collect::<Vec<_>>()
                .join("\n"),
            false,
        );
    }
    let path = if path.is_empty() {
        Some(GUIDE.into())
    } else {
        relative(path)
    };
    let Some(file) = files.iter().find(|file| path.as_deref() == Some(file.path)) else {
        return Receipt::error("Use a path from the files listed by the loaded Skill.");
    };
    if section.is_empty() {
        return Receipt::new(file.text.to_owned(), false);
    }
    if !is_markdown(file.path) {
        return Receipt::error("The section parameter is supported only for Markdown resources.");
    }
    markdown_section(file.text, section)
}

fn markdown_section(body: &str, section: &str) -> Receipt {
    let wanted = guide_heading(section)
        .map_or(section, |(_, title)| title)
        .to_lowercase();
    let mut selected = Vec::new();
    let mut titles = Vec::new();
    let mut chosen = None;
    for line in body.split_terminator(guide_line_separator) {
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
        return Receipt::error(&format!(
            "Section not found. Copy an available heading exactly. Available headings: {}",
            titles.join(", ")
        ));
    }
    let text = selected.join("\n");
    Receipt::new(
        format!("{}\n", text.trim_end_matches(guide_whitespace)),
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const KNOWLEDGE: &str = "# Understand and explain Galaris\n## Conceptual foundation\n\
        ## Choose a workflow with the user\n## Find reliable instructions\n\
        ## Guide users through the interface\n## Help without inventing context\n";
    const LAB: &str = "# Source\n## Selected section\nRead this.\n## Other section\nDo not read.\n";
    const KNOWLEDGE_READER: &str = "skill_galaris_knowledge_read_file";
    const LAB_READER: &str = "skill_galaris_lab_read_file";

    fn files(id: &str) -> Option<Vec<Resource<'static>>> {
        let guide = if id == "galaris-knowledge" {
            KNOWLEDGE
        } else {
            "# Synthetic guide\nLocal instructions."
        };
        let mut files = vec![Resource {
            path: GUIDE,
            text: guide,
            size: guide.len() as u64,
        }];
        if id == "galaris-knowledge" {
            files.push(Resource {
                path: "runtime.yaml",
                text: "loading: eager\n",
                size: 15,
            });
        } else if id == "galaris-lab" {
            files.push(Resource {
                path: "references/fictional.md",
                text: LAB,
                size: LAB.len() as u64,
            });
        }
        Some(files)
    }

    fn initial() -> Projection {
        Projection::new(
            READERS.map(|(id, _)| Manifest {
                id,
                description: "Synthetic built-in guidance",
                eager: id == "galaris-knowledge",
            }),
            files,
        )
        .unwrap()
    }

    #[test]
    fn bootstrap_definitions_match_the_sdk_capture() {
        // Model-visible descriptions and schemas from the historical
        // offered-definitions.json audit. Only headings needed to form the
        // schema are used as fixture content here, not the complete guide.
        assert_eq!(initial().tools(), json!([
            {"type":"function", "name":"load_capability",
             "description":"Load a listed capability whenever it is plausibly relevant to the task. Loading makes the capability instructions and any tools it provides available.",
             "parameters":{
                "description":"Typed arguments for a `load_capability` tool call.",
                "properties":{"id":{"description":"The id of the capability to load.","title":"Id","type":"string"}},
                "required":["id"],"title":"LoadCapabilityArgs","type":"object"
             }},
            {"type":"function", "name":"skill_galaris_knowledge_read_file",
             "description":"List files from the loaded 'galaris-knowledge' skill when path and section are empty, or read one text resource by its relative path. For Markdown, set section to an exact heading to return only that section and its subsections; without path, read SKILL.md. Copy exact path and heading values without translating or paraphrasing them. Exact available resource paths: SKILL.md, runtime.yaml.",
             "parameters":{"type":"object","additionalProperties":false,
                "properties":{"path":{"default":"","type":"string"},
                    "section":{"default":"","type":"string",
                     "description":"Empty, or one exact Markdown heading from the loaded skill package. Never translate or paraphrase it.",
                     "enum":["","Understand and explain Galaris","Conceptual foundation",
                             "Choose a workflow with the user","Find reliable instructions",
                             "Guide users through the interface","Help without inventing context"]}}}}
        ]).as_array().unwrap().clone());

        let instructions = initial().instructions("Base");
        assert!(instructions.contains(KNOWLEDGE.trim()));
        assert!(instructions.contains(KNOWLEDGE_READER));
        assert!(instructions.contains("- galaris-lab: Synthetic built-in guidance"));
        assert!(!instructions.contains("Local instructions."));
    }

    #[test]
    fn loading_mounts_only_the_selected_package_and_uses_its_sealed_text() {
        let mut projection = initial();
        for (name, args) in [
            (LAB_READER, json!({"path":"SKILL.md"})),
            (LOAD, json!({"id":"galaris-knowledge"})),
            (LOAD, json!({"id":"unlisted"})),
            ("run_script", json!({"id":"galaris"})),
        ] {
            let denied = projection
                .invoke(name, &args, |_| {
                    panic!("unbound Skill must not be resolved")
                })
                .unwrap();
            assert!(!denied.success);
        }
        let load = projection
            .invoke(LOAD, &json!({"id":"galaris-lab"}), files)
            .unwrap();
        assert!(load.success && load.content.contains("Local instructions."));
        assert_eq!(load.model_content(), "{}");
        assert!(projection.instructions("Base").contains(LAB_READER));
        assert_eq!(
            projection
                .tools()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>(),
            [LOAD, KNOWLEDGE_READER, LAB_READER]
        );
        let read = projection
            .invoke(
                LAB_READER,
                &json!({"path":"references/fictional.md","section":"Selected section"}),
                files,
            )
            .unwrap();
        assert!(read.success);
        assert_eq!(read.model_content(), "## Selected section\nRead this.\n");
    }
}
