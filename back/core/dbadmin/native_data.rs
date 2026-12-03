//! Compiled datasets and reconcilers, and one dependency planner for both runtimes.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;

use galaris_database::Settings;
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::dataset_merge::Counts;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Dataset,
    Reconciler,
}

impl Kind {
    fn plural(self) -> &'static str {
        match self {
            Self::Dataset => "datasets",
            Self::Reconciler => "reconcilers",
        }
    }

    pub(crate) fn singular(self) -> &'static str {
        match self {
            Self::Dataset => "dataset",
            Self::Reconciler => "reconciler",
        }
    }
}

#[derive(Serialize)]
struct Spec {
    kind: Kind,
    key: &'static str,
    depends_on: &'static [&'static str],
    required: bool,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Receipt {
    Dataset { counts: Counts },
    Reconciler,
}

#[derive(Serialize)]
pub(crate) struct Completed {
    key: String,
    receipt: Receipt,
}

pub enum ReconcileEvent {
    Progress,
    Notice { object: String, message: String },
}

pub(crate) fn report_notice(database: &Settings, key: &str, event: ReconcileEvent) -> Result<(), String> {
    if let ReconcileEvent::Notice { object, message } = event {
        let mut stderr = std::io::stderr().lock();
        writeln!(stderr, "DbAdmin data notice for {key}: {}", crate::failure_evidence::scrub(database, &format!("{object}: {message}")))
            .map_err(|error| format!("write DbAdmin data notice: {}", error.kind()))?;
    }
    Ok(())
}

pub struct ReconcileContext<'a> {
    pub database: &'a Settings,
    pub file_root: &'a Path,
    pub report: &'a mut dyn FnMut(ReconcileEvent) -> Result<(), String>,
}

type Execution<'a> = Pin<Box<dyn Future<Output = Result<Receipt, String>> + 'a>>;

trait Handler {
    fn execute<'a>(&'a self, context: ReconcileContext<'a>) -> Execution<'a>;
}

struct Dataset<F>(F);

impl<F: AsyncFn(&Settings) -> Result<Counts, String>> Handler for Dataset<F> {
    fn execute<'a>(&'a self, context: ReconcileContext<'a>) -> Execution<'a> {
        Box::pin(async move { (self.0)(context.database).await.map(|counts| Receipt::Dataset { counts }) })
    }
}

struct Reconciler<F>(F);

impl<F: for<'a> AsyncFn(ReconcileContext<'a>) -> Result<(), String>> Handler for Reconciler<F> {
    fn execute<'a>(&'a self, context: ReconcileContext<'a>) -> Execution<'a> {
        Box::pin(async move { (self.0)(context).await.map(|()| Receipt::Reconciler) })
    }
}

struct Entry {
    group: &'static str,
    spec: Spec,
    handler: Box<dyn Handler>,
    standalone_bootstrap: bool,
}

#[derive(Default)]
pub struct Catalogue {
    entries: BTreeMap<&'static str, Entry>,
}

impl Catalogue {
    pub fn register_dataset(
        &mut self, group: &'static str, key: &'static str, depends_on: &'static [&'static str],
        required: bool, handler: impl AsyncFn(&Settings) -> Result<Counts, String> + 'static,
    ) -> Result<(), String> {
        self.register(group, Spec { kind: Kind::Dataset, key, depends_on, required }, Dataset(handler), true)
    }

    pub fn register_reconciler(
        &mut self, group: &'static str, key: &'static str, depends_on: &'static [&'static str],
        required: bool, handler: impl for<'a> AsyncFn(ReconcileContext<'a>) -> Result<(), String> + 'static,
    ) -> Result<(), String> {
        self.register(group, Spec { kind: Kind::Reconciler, key, depends_on, required }, Reconciler(handler), true)
    }

    /// A native effect whose original graph still needs a legacy predecessor.
    /// Mixed synchronization can run it in order; the restricted standalone
    /// bootstrap must not run it before that predecessor.
    pub fn register_mixed_reconciler(
        &mut self, group: &'static str, key: &'static str, depends_on: &'static [&'static str],
        required: bool, handler: impl for<'a> AsyncFn(ReconcileContext<'a>) -> Result<(), String> + 'static,
    ) -> Result<(), String> {
        self.register(group, Spec { kind: Kind::Reconciler, key, depends_on, required }, Reconciler(handler), false)
    }

    fn register(
        &mut self, group: &'static str, spec: Spec, handler: impl Handler + 'static,
        standalone_bootstrap: bool,
    ) -> Result<(), String> {
        if self.entries.contains_key(spec.key) {
            return Err(format!("Duplicate compiled DbAdmin data key {:?}", spec.key));
        }
        self.entries.insert(spec.key, Entry { group, spec, handler: Box::new(handler), standalone_bootstrap });
        Ok(())
    }

    pub(crate) fn declarations(&self) -> Vec<serde_json::Value> {
        self.entries.values().map(|entry| {
            let mut declaration = json!({"group": entry.group, "contribution": entry.spec});
            if !entry.standalone_bootstrap {
                declaration["standalone_bootstrap"] = json!(false);
            }
            declaration
        }).collect()
    }

    pub fn describe(&self, output: &mut impl Write) -> Result<(), String> {
        send(output, json!(self.declarations())).map_err(str::to_owned)
    }

    pub(crate) fn plan(&self, candidates: &[Candidate]) -> Result<Plan, String> {
        let mut nodes = BTreeMap::new();
        for candidate in candidates {
            let (key, kind, depends_on, required) = match candidate {
                Candidate::Python { kind, key, depends_on, required } => {
                    if self.entries.contains_key(key.as_str()) {
                        return Err(format!("DbAdmin data contribution {key:?} must use its compiled declaration"));
                    }
                    (key.as_str(), *kind, depends_on.iter().map(String::as_str).collect(), *required)
                }
                Candidate::Rust { key } => {
                    let spec = &self.entries.get(key.as_str())
                        .ok_or_else(|| format!("Unknown compiled DbAdmin data contribution {key:?}"))?.spec;
                    (spec.key, spec.kind, spec.depends_on.to_vec(), spec.required)
                }
            };
            if nodes.insert(key, Node { kind, depends_on, required }).is_some() {
                return Err(format!("Duplicate DbAdmin {} key '{key}'", kind.singular()));
            }
        }
        let mut completed = BTreeSet::new();
        let datasets = order(&nodes, Kind::Dataset, &mut completed)?;
        let reconcilers = order(&nodes, Kind::Reconciler, &mut completed)?;
        let nodes = nodes.into_iter().map(|(key, node)| (key.to_owned(), PlannedNode {
            depends_on: node.depends_on.into_iter().map(str::to_owned).collect(),
            required: node.required,
        })).collect();
        Ok(Plan { datasets: datasets.into_iter().map(str::to_owned).collect(),
                  reconcilers: reconcilers.into_iter().map(str::to_owned).collect(), nodes })
    }

    pub async fn execute<'a>(&'a self, key: &str, context: ReconcileContext<'a>) -> Result<Receipt, String> {
        let entry = self.entries.get(key)
            .ok_or_else(|| format!("Unknown compiled DbAdmin data contribution {key:?}"))?;
        entry.handler.execute(context).await
    }

    pub(crate) fn kind_and_requirement(&self, key: &str) -> Option<(Kind, bool)> {
        self.entries.get(key).map(|entry| (entry.spec.kind, entry.spec.required))
    }

    pub(crate) fn compiled_plan(&self) -> Result<Plan, String> {
        self.plan(&self.compiled_candidates())
    }

    pub(crate) fn compiled_candidates(&self) -> Vec<Candidate> {
        self.entries.keys().map(|key| Candidate::Rust { key: (*key).into() }).collect()
    }

    pub(crate) fn standalone_bootstrap_plan(&self) -> Result<Plan, String> {
        let candidates = self.entries.values().filter(|entry| entry.standalone_bootstrap)
            .map(|entry| Candidate::Rust { key: entry.spec.key.into() }).collect::<Vec<_>>();
        self.plan(&candidates)
    }

    /// Run only the compiled graph, in the same order used by the hybrid
    /// orchestrator. Each contribution still owns its transaction.
    pub(crate) async fn apply_compiled(
        &self,
        plan: Plan,
        database: &Settings,
        file_root: &Path,
        mut report: impl FnMut(&str, ReconcileEvent) -> Result<(), String>,
    ) -> Result<Vec<Completed>, String> {
        let mut completed = Vec::new();
        let mut failures = Vec::new();
        let mut failed = BTreeSet::new();
        for key in plan.datasets.iter().chain(&plan.reconcilers) {
            let spec = &self.entries[key.as_str()].spec;
            let result = if let Some(dependency) = plan.failed_dependency(key, &failed) {
                Err(format!("blocked by {dependency}"))
            } else {
                self.execute(key, ReconcileContext {
                    database,
                    file_root,
                    report: &mut |event| report(key, event),
                }).await
            };
            match result {
                Ok(receipt) => completed.push(Completed { key: key.clone(), receipt }),
                Err(error) => {
                    let severity = if spec.required { "required" } else { "optional" };
                    failures.push(format!("{severity} {} {key}: {}", spec.kind.singular(), scrub(database, &error)));
                    failed.insert(key.clone());
                }
            }
        }
        // A degraded bootstrap must not make the listener ready either.
        if failures.is_empty() { Ok(completed) } else { Err(failures.join("\n")) }
    }
}

struct Node<'a> {
    kind: Kind,
    depends_on: Vec<&'a str>,
    required: bool,
}

fn order<'a>(
    nodes: &BTreeMap<&'a str, Node<'a>>, kind: Kind, completed: &mut BTreeSet<&'a str>,
) -> Result<Vec<&'a str>, String> {
    let mut pending: BTreeSet<_> = nodes.iter().filter(|(_, node)| node.kind == kind)
        .map(|(key, _)| *key).collect();
    let missing: BTreeSet<_> = pending.iter().flat_map(|key| nodes[key].depends_on.iter().copied())
        .filter(|key| !nodes.contains_key(key) || (kind == Kind::Dataset && nodes[key].kind != kind))
        .collect();
    if !missing.is_empty() {
        return Err(format!("DbAdmin {} depend on unknown keys: {}", kind.plural(), joined(missing)));
    }
    let mut ordered = Vec::new();
    while !pending.is_empty() {
        // Same lexical waves as the original ordering, even when a newly ready
        // node would sort before another member of the current wave.
        let ready: Vec<_> = pending.iter().copied()
            .filter(|key| nodes[key].depends_on.iter().all(|key| completed.contains(key)))
            .collect();
        if ready.is_empty() {
            return Err(format!("DbAdmin {} dependency cycle: {}", kind.singular(), joined(pending)));
        }
        for key in ready {
            pending.remove(key);
            completed.insert(key);
            ordered.push(key);
        }
    }
    Ok(ordered)
}

fn joined(keys: BTreeSet<&str>) -> String {
    keys.into_iter().collect::<Vec<_>>().join(", ")
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "owner", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Candidate {
    Python {
        kind: Kind,
        key: String,
        depends_on: Vec<String>,
        #[serde(default = "required_when_omitted")]
        required: bool,
    },
    Rust { key: String },
}

impl Candidate {
    pub(crate) fn legacy_key(&self) -> Option<&str> {
        match self {
            Self::Python { key, .. } => Some(key),
            Self::Rust { .. } => None,
        }
    }
}

fn required_when_omitted() -> bool { true }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanRequest {
    candidates: Vec<Candidate>,
}

#[derive(Serialize)]
pub(crate) struct Plan {
    pub(crate) datasets: Vec<String>,
    pub(crate) reconcilers: Vec<String>,
    #[serde(skip)]
    nodes: BTreeMap<String, PlannedNode>,
}

struct PlannedNode {
    depends_on: Vec<String>,
    required: bool,
}

impl Plan {
    pub(crate) fn required(&self, key: &str) -> bool {
        self.nodes[key].required
    }

    pub(crate) fn failed_dependency<'a>(&'a self, key: &str, failed: &BTreeSet<String>) -> Option<&'a str> {
        self.nodes[key].depends_on.iter().find(|dependency| failed.contains(*dependency)).map(String::as_str)
    }
}

pub fn run_plan(
    catalogue: &Catalogue, input: &mut impl BufRead, output: &mut impl Write,
) -> Result<(), String> {
    let request: PlanRequest = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid DbAdmin data plan request")?;
    let response = match catalogue.plan(&request.candidates) {
        Ok(plan) => json!({"status": "ok", "plan": plan}),
        Err(message) => json!({"status": "invalid", "message": message}),
    };
    send(output, response).map_err(str::to_owned)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunRequest {
    database: Settings,
    key: String,
    #[serde(default = "default_file_root")]
    file_root: PathBuf,
}

fn default_file_root() -> PathBuf {
    PathBuf::from("/data/files")
}

pub fn run_command(
    catalogue: &Catalogue, input: &mut impl BufRead, output: &mut impl Write,
) -> Result<(), String> {
    let request: RunRequest = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid compiled DbAdmin data request")?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|error| format!("start compiled DbAdmin dataset/reconciler runtime: {error}"))?;
    let result = {
        let report = &mut |event| {
            let frame = match event {
                ReconcileEvent::Progress => json!({"kind": "progress"}),
                ReconcileEvent::Notice { object, message } => json!({
                    "kind": "notice",
                    "object": scrub(&request.database, &object),
                    "message": scrub(&request.database, &message),
                }),
            };
            send(output, frame).map_err(str::to_owned)
        };
        runtime.block_on(catalogue.execute(&request.key, ReconcileContext {
            database: &request.database, file_root: &request.file_root, report,
        }))
    };
    match result {
        Ok(receipt) => send(output, serde_json::to_value(receipt).map_err(|_| "encode DbAdmin data receipt")?)
            .map_err(str::to_owned),
        Err(cause) => {
            let cause = scrub(&request.database, &cause);
            if catalogue.entries.get(request.key.as_str()).is_some_and(|entry| entry.spec.kind == Kind::Reconciler)
                && let Err(error) = send(output, json!({"kind": "error", "message": cause}))
            {
                return Err(format!("{cause}\nreport DbAdmin reconciliation failure: {error}"));
            }
            Err(cause)
        }
    }
}

fn scrub(database: &Settings, message: &str) -> String {
    database.scrub_secrets(message).chars().filter(|ch| *ch != '\0').take(4_000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_data_graph_needs_no_python_declarations() {
        let mut catalogue = Catalogue::default();
        catalogue.register_dataset("probe", "a", &["c"], true, async |_| Ok(Counts::default())).unwrap();
        catalogue.register_dataset("probe", "b", &[], true, async |_| Ok(Counts::default())).unwrap();
        catalogue.register_dataset("probe", "c", &[], true, async |_| Ok(Counts::default())).unwrap();
        catalogue.register_dataset("probe", "d", &["b"], true, async |_| Ok(Counts::default())).unwrap();
        catalogue.register_reconciler("probe", "repair", &["a"], true, async |_| Ok(())).unwrap();
        let selected = ["repair", "a", "b", "c", "d"].map(|key| Candidate::Rust { key: key.into() });
        let plan = catalogue.plan(&selected).unwrap();
        assert_eq!(plan.datasets, ["b", "c", "a", "d"]);
        assert_eq!(plan.reconcilers, ["repair"]);
    }

    #[test]
    fn standalone_bootstrap_omits_only_declared_mixed_reconcilers() {
        let mut catalogue = Catalogue::default();
        catalogue.register_reconciler("probe", "local", &[], true, async |_| Ok(())).unwrap();
        catalogue.register_mixed_reconciler("probe", "repair", &["legacy"], true, async |_| Ok(())).unwrap();
        assert_eq!(catalogue.standalone_bootstrap_plan().unwrap().reconcilers, ["local"]);
        assert!(matches!(catalogue.compiled_plan(), Err(error) if error.ends_with("unknown keys: legacy")));
        let plan = catalogue.plan(&[
            Candidate::Rust { key: "repair".into() }, Candidate::Rust { key: "local".into() },
            Candidate::Python { kind: Kind::Reconciler, key: "legacy".into(), depends_on: vec!["local".into()], required: true },
        ]).unwrap();
        assert_eq!(plan.reconcilers, ["local", "legacy", "repair"]);
        catalogue.register_reconciler("probe", "downstream", &["repair"], true, async |_| Ok(())).unwrap();
        assert!(matches!(catalogue.standalone_bootstrap_plan(), Err(error) if error.ends_with("unknown keys: repair")));
    }

    #[tokio::test]
    async fn compiled_bootstrap_keeps_dependency_order_and_blocks_readiness_after_failures() {
        use std::{cell::RefCell, rc::Rc};

        let events = Rc::new(RefCell::new(Vec::new()));
        let recorder = events.clone();
        let mut catalogue = Catalogue::default();
        catalogue.register_dataset("probe", "base", &[], true, async move |_| {
            recorder.borrow_mut().push("base");
            Ok(Counts::default())
        }).unwrap();
        catalogue.register_dataset("probe", "broken", &["base"], false, async |_| {
            Err("invalid synthetic-password".into())
        }).unwrap();
        catalogue.register_reconciler("probe", "blocked", &["broken"], true, async |_| {
            panic!("a dependent must not run");
        }).unwrap();
        let recorder = events.clone();
        catalogue.register_reconciler("probe", "independent", &["base"], true, async move |_| {
            recorder.borrow_mut().push("independent");
            Ok(())
        }).unwrap();
        let database = Settings::new("unused".into(), 5432, "unused".into(), "unused".into(),
            "synthetic-password".into(), 1_000, 100);
        let failure = catalogue.apply_compiled(
            catalogue.compiled_plan().unwrap(), &database, Path::new("/data/files"), |_, _| Ok(()),
        ).await.err().expect("failed graph must block startup");
        assert_eq!(*events.borrow(), ["base", "independent"]);
        assert!(failure.contains("optional dataset broken"));
        assert!(failure.contains("required reconciler blocked: blocked by broken"));
        assert!(!failure.contains("synthetic-password"));
    }

    #[test]
    fn a_dataset_cannot_depend_on_a_later_reconciler() {
        let mut catalogue = Catalogue::default();
        catalogue.register_dataset("probe", "source", &["repair"], true, async |_| Ok(Counts::default())).unwrap();
        catalogue.register_reconciler("probe", "repair", &[], true, async |_| Ok(())).unwrap();
        let selected = ["source", "repair"].map(|key| Candidate::Rust { key: key.into() });
        assert!(matches!(catalogue.plan(&selected), Err(error) if error == "DbAdmin datasets depend on unknown keys: repair"));
    }
}
