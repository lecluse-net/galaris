//! Validate the edited model and resolve only the documents in its saved snapshot.
use std::{
    collections::{HashMap, HashSet},
    process::Stdio,
    sync::LazyLock,
    time::Duration,
};

use roxmltree::{Document, Node, NodeId};
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, process::Command, sync::Semaphore};
use url::Url;

use super::{BPMN, ID_NAMESPACES, children, invalid, ncname};
use crate::core::http::ApiError;

mod references;
#[cfg(test)]
mod tests;

pub(super) async fn validate<'input>(
    xml: &'input str,
    sources: Option<&'input Value>,
) -> Result<Option<Bundle<'input>>, ApiError> {
    let bundle = if let Some(sources) = sources {
        Some(Bundle::new(xml, sources)?)
    } else {
        document(xml, false)?;
        None
    };
    validate_schema(xml).await?;
    if let Some(bundle) = &bundle {
        bundle.validate_references()?;
    }
    Ok(bundle)
}

async fn validate_schema(xml: &str) -> Result<(), ApiError> {
    // The string has already been decoded and checked for DTDs. Ignore any
    // encoding hint just like the UTF-8 parser in the original implementation.
    let xml = xml.trim_start_matches('\u{feff}');
    let xml = if xml
        .strip_prefix("<?xml")
        .is_some_and(|s| s.starts_with(char::is_whitespace))
    {
        xml.split_once("?>")
            .ok_or_else(|| invalid("Invalid process XML"))?
            .1
    } else {
        xml
    };
    static VALIDATORS: Semaphore = Semaphore::const_new(4);
    tokio::time::timeout(Duration::from_secs(5), async {
        let _slot = VALIDATORS
            .acquire()
            .await
            .map_err(|_| ApiError::internal())?;
        // Bound the entire validator. libxml2 2.15 can reject valid input
        // with a zero-byte limit when xmllint handles --maxmem itself.
        let mut child = Command::new("/usr/bin/prlimit")
            .env_clear()
            .args([
                "--as=134217728",
                "--",
                "/usr/bin/xmllint",
                "--nonet",
                "--noout",
                "--schema",
                "/opt/galaris-bpmn/BPMN20.xsd",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            // Diagnostics may quote arbitrary user content and file locations.
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| ApiError::internal())?;
        let mut input = child.stdin.take().ok_or_else(ApiError::internal)?;
        let written = input.write_all(xml.as_bytes()).await;
        drop(input);
        match child.wait().await.map_err(|_| ApiError::internal())?.code() {
            Some(0) if written.is_ok() => Ok(()),
            Some(1 | 3 | 4) => Err(invalid("The process XML does not match the import schema")),
            _ => Err(ApiError::internal()),
        }
    })
    .await
    .map_err(|_| ApiError::internal())?
}

fn document(xml: &str, imported: bool) -> Result<Document<'_>, ApiError> {
    static DECLARATION: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)<!\s*(DOCTYPE|ENTITY)").unwrap());
    if xml.len() > 2_000_000 || DECLARATION.is_match(xml) {
        return Err(invalid(
            "The process XML exceeds the size limit or contains forbidden entities",
        ));
    }
    let doc = Document::parse(xml).map_err(|_| invalid("Invalid process XML"))?;
    let root = doc.root_element();
    if !root.has_tag_name((BPMN, "definitions")) || !root.has_attribute("targetNamespace") {
        return Err(invalid("Process definitions require targetNamespace"));
    }
    let mut ids = HashSet::new();
    for node in root.descendants().filter(Node::is_element) {
        if let Some(ns) = node.tag_name().namespace()
            && ID_NAMESPACES.contains(&ns)
            && let Some(id) = node.attribute("id")
        {
            if imported && ns != ID_NAMESPACES[4] && !ncname(id.trim()) {
                return Err(invalid("Invalid process XML identifier"));
            }
            if !ids.insert(id.trim()) {
                return Err(invalid("process XML identifiers must be globally unique"));
            }
        }
    }
    if imported {
        let marker = root.attribute((ID_NAMESPACES[4], "processRef"));
        let mut selected = marker.is_none();
        for process in children(root, &["process"]) {
            selected |= marker == process.attribute("id");
            if let Some(flag) = process.attribute("isExecutable").map(str::trim) {
                match flag {
                    "0" | "false" => (),
                    "1" | "true" if process.attribute("processType") != Some("Public") => (),
                    _ => return Err(invalid("Invalid process isExecutable declaration")),
                }
            }
        }
        if !selected {
            return Err(invalid("Unknown process selection"));
        }
    }
    Ok(doc)
}

pub(super) fn qualified_reference<'a, 'r>(
    owner: Node<'a, '_>,
    raw: &'r str,
) -> (&'r str, Option<&'a str>) {
    let raw = raw.trim();
    let Some((prefix, name)) = raw.rsplit_once(':') else {
        return (raw, None);
    };
    match owner.lookup_namespace_uri(Some(prefix)) {
        Some(namespace) => (name, Some(namespace)),
        None => ("", None),
    }
}

fn location(base: &Url, path: &str) -> Result<Url, ApiError> {
    let mut url = base
        .join(path)
        .map_err(|_| invalid("Invalid process import location"))?;
    if url.fragment().is_some_and(|fragment| !fragment.is_empty()) {
        return Err(invalid("Process import locations cannot contain a fragment"));
    }
    url.set_fragment(None);
    Ok(url)
}

struct Model<'input> {
    path: &'input str,
    doc: Document<'input>,
    symbols: HashMap<String, NodeId>,
    visible: HashSet<usize>,
}

pub(super) struct Bundle<'input> {
    models: Vec<Model<'input>>,
}

impl<'input> Bundle<'input> {
    pub(super) fn new(xml: &'input str, sources: &'input Value) -> Result<Self, ApiError> {
        let malformed = || invalid("Invalid saved process import sources");
        let primary = sources["location"].as_str().ok_or_else(malformed)?;
        let imports = sources["imports"].as_object().ok_or_else(malformed)?;
        let base = Url::parse("https://bpmn.invalid/").unwrap();
        let main = location(&base, primary)?;
        let mut files = HashMap::from([(main.clone(), (primary, xml))]);
        let mut bytes = xml.len();
        if imports.len() > 32 {
            return Err(invalid(
                "Process import sources exceed the document count limit",
            ));
        }
        for (path, value) in imports {
            let content = value.as_str().ok_or_else(malformed)?;
            bytes += content.len();
            if bytes > 18_000_000 {
                return Err(invalid("Process import sources exceed the byte limit"));
            }
            if files
                .insert(location(&base, path)?, (path.as_str(), content))
                .is_some()
            {
                return Err(invalid("Duplicate process source location"));
            }
        }

        // Register each location when queued, including cycles back to the main model.
        let mut queue = vec![main.clone()];
        let mut indices = HashMap::from([(main, 0usize)]);
        let mut models = Vec::new();
        let mut edges = Vec::new();
        while models.len() < queue.len() {
            let uri = queue[models.len()].clone();
            let &(path, content) = files
                .get(&uri)
                .ok_or_else(|| invalid("Missing process import source"))?;
            let doc = document(content, !models.is_empty())?;
            let root = doc.root_element();
            let mut direct = HashMap::new();
            for element in children(root, &["import"]) {
                if element.attribute("importType").map(str::trim) != Some(BPMN) {
                    continue;
                }
                let namespace = element.attribute("namespace").unwrap_or_default().trim();
                if namespace.is_empty() {
                    return Err(invalid("A process import requires a namespace"));
                }
                let target = match element.attribute("location").map(str::trim) {
                    Some(path) if !path.is_empty() => location(&uri, path)?,
                    _ => location(&base, namespace)?,
                };
                if !files.contains_key(&target) {
                    return Err(invalid("Missing process import source"));
                }
                let index = *indices.entry(target.clone()).or_insert_with(|| {
                    queue.push(target);
                    queue.len() - 1
                });
                if direct
                    .insert(index, namespace.to_owned())
                    .is_some_and(|old| old != namespace)
                {
                    return Err(invalid("Process import namespace mismatch"));
                }
            }
            let symbols = root
                .descendants()
                .filter(|n| n.tag_name().namespace() == Some(BPMN))
                .filter_map(|n| Some((n.attribute("id")?.trim().to_owned(), n.id())))
                .collect();
            edges.push(direct);
            models.push(Model {
                path,
                doc,
                symbols,
                visible: HashSet::new(),
            });
        }
        for (index, dependencies) in edges.iter().enumerate() {
            for (&target, namespace) in dependencies {
                if models[target]
                    .doc
                    .root_element()
                    .attribute("targetNamespace")
                    != Some(namespace.as_str())
                {
                    return Err(invalid("Process import namespace mismatch"));
                }
            }
            let mut pending = vec![index];
            while let Some(next) = pending.pop() {
                if models[index].visible.insert(next) {
                    pending.extend(edges[next].keys().copied());
                }
            }
        }
        Ok(Self { models })
    }

    pub(super) fn roots(&self) -> impl Iterator<Item = Node<'_, 'input>> {
        self.models.iter().map(|model| model.doc.root_element())
    }

    pub(super) fn sources(&self) -> Value {
        let imports: serde_json::Map<String, Value> = self
            .models
            .iter()
            .skip(1)
            .map(|model| (model.path.to_owned(), Value::from(model.doc.input_text())))
            .collect();
        json!({"location":self.models[0].path, "imports":imports})
    }

    fn owner(&self, node: Node<'_, '_>) -> Result<usize, ApiError> {
        self.models
            .iter()
            .position(|model| std::ptr::eq(&model.doc, node.document()))
            .ok_or_else(ApiError::internal)
    }

    pub(super) fn resolve<'a>(
        &'a self,
        owner: Node<'a, 'input>,
        raw: &str,
    ) -> Result<Option<Node<'a, 'input>>, ApiError> {
        let (id, ns) = qualified_reference(owner, raw);
        if !ncname(id) {
            return Ok(None);
        }
        let current = self.owner(owner)?;
        let mut result = None;
        for &index in &self.models[current].visible {
            let model = &self.models[index];
            if ns.map_or(index != current, |ns| {
                model.doc.root_element().attribute("targetNamespace") != Some(ns)
            }) {
                continue;
            }
            if let Some(symbol) = model.symbols.get(id) {
                if result.is_some() {
                    return Err(invalid("Ambiguous process reference"));
                }
                result = model.doc.get_node(*symbol);
            }
        }
        Ok(result)
    }
}
