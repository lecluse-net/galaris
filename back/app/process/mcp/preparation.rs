//! A typed dossier is scoped to one direct Chat participant and one immutable
//! local definition. No start job exists before a separate launch decision.
use super::*;
use crate::app::process::{
    signal_starts::projection,
    execution_plan::Plan,
    realtime,
    scheduled_admission::{self as admission, Definition},
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;
pub(in crate::app::process) mod collection;
mod persistence;

pub(in crate::app::process) async fn verify_sources(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    snapshot: &Value,
) -> Result<bool, sqlx::Error> {
    let (Ok(room), Ok(user), Some(fields), Some(values)) = (
        serde_json::from_value(snapshot["native_room"].clone()),
        serde_json::from_value(snapshot["native_participant"].clone()),
        snapshot["definition"]["graph"]["variables"].as_array(),
        snapshot["input"].as_object(),
    ) else {
        return Ok(false);
    };
    let live = match collection::sources(tx, room, agent, user, Some(run), fields, values).await {
        Ok(live) => live,
        Err(InferenceError::Storage) => {
            return Err(sqlx::Error::Protocol(
                "Cannot verify process input sources".into(),
            ));
        }
        Err(_) => return Ok(false),
    };
    let mut verified = values.clone();
    let mut issues = Map::new();
    collection::validate_sources(fields, &mut verified, &live, None, &mut issues);
    Ok(issues.is_empty() && json!(live) == snapshot["input_sources"])
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    workflow_id: String,
    input: Option<Map<String, Value>>,
    #[serde(default)]
    typed_values: bool,
    start_event_id: Option<String>,
    actor_assignments: Option<Map<String, Value>>,
}

pub(crate) struct Inputs {
    agent: i32,
    user: i32,
    round: Uuid,
    room: Uuid,
    origin: Uuid,
    definition: i32,
    row: Definition,
    plan: Plan,
    graph: Value,
    assignments: Map<String, Value>,
    scope: Value,
    fingerprint: String,
    prior: Value,
    observed: Option<persistence::Observed>,
    fields: Vec<Value>,
    known: Map<String, Value>,
    proposed: Map<String, Value>,
    proposed_names: BTreeSet<String>,
    issues: Map<String, Value>,
    attachments: Vec<String>,
    sources: BTreeMap<String, Value>,
    message: String,
    pub(crate) prompt: String,
}

fn hash(mut data: Value) -> String {
    data.sort_all_objects();
    hex::encode(Sha256::digest(data.to_string()))
}
pub(crate) async fn inputs(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    room: Uuid,
    round: Uuid,
    raw: Value,
) -> Result<Inputs, InferenceError> {
    let args: Arguments = serde_json::from_value(raw).map_err(|_| INVALID)?;
    if args.workflow_id.trim().is_empty() {
        return Err(INVALID);
    }
    let workflow = args.workflow_id.trim();
    let definition:i32=sqlx::query_scalar("SELECT d.id FROM public.process_definitions d JOIN public.services s ON s.id=d.service_id AND s.code='galaris'
 WHERE d.engine_process_id=$1 AND d.deleted_at IS NULL AND d.code IS NOT NULL AND NOT d.archived
   AND EXISTS(SELECT FROM public.share_effective_access e WHERE e.share_id=d.share_id AND e.agent_id=$2)
 FOR SHARE OF d,s")
 .bind(workflow).bind(agent).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let mut row = admission::visible_definition(tx, agent, definition, false)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let (id, participant, message, attached) =
        crate::app::conversation::lock_preparation_input(tx, room, round, user)
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
    let attached = serde_json::from_value::<Vec<String>>(attached).map_err(|_| DENIED)?;
    let scope = json!([room, agent, user, participant]);
    let (origin,prior)=sqlx::query_as::<_,(Uuid,Value)>("SELECT id,process_preparations->$3::text FROM public.conversation_rounds
 WHERE room_id=$1 AND requester_user_id=$2 AND process_preparations->$3::text->'native_scope'=$4
 AND (process_preparations->$3::text->>'run_id' IS NULL OR EXISTS(
   SELECT FROM public.process_runs r WHERE r.id::text=process_preparations->$3::text->>'run_id' AND r.deleted_at IS NULL
   AND (r.status='waiting' OR process_preparations->$3::text->'last_round'=to_jsonb($5::uuid))))
 AND (process_preparations->$3::text->>'status' IN ('ready','collecting') OR process_preparations->$3::text->'last_round'=to_jsonb($5::uuid))
 ORDER BY created_at DESC,id DESC LIMIT 1 FOR SHARE")
 .bind(room).bind(user).bind(workflow).bind(&scope).bind(round).fetch_optional(&mut **tx).await.map_err(storage)?.unwrap_or((round,Value::Null));
    if !prior.is_null() && prior["definition"] != definition {
        return Err(DENIED);
    }
    // Access follows the current definition. Once a run is reserved, an
    // editor save must not silently replace the contract the human accepted.
    if !prior["run_id"].is_null() && prior["definition_revision"] != row.revision {
        row =
            persistence::reserved_definition(tx, &prior, origin, agent, user, definition, workflow)
                .await?;
    }
    let start = args
        .start_event_id
        .as_deref()
        .or_else(|| prior["start_event_id"].as_str());
    let mut graph = projection::select(row.xml.as_deref().ok_or(DENIED)?, start, &Value::Null)
        .map_err(|_| INVALID)?
        .graph()
        .filter(|g| g["schema_version"] == "galaris.bpmn/v2")
        .ok_or(INVALID)?;
    let mut assignments = prior["actor_assignments"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    for (role, requested) in args.actor_assignments.unwrap_or_default() {
        if assignments
            .get(&role)
            .is_some_and(|frozen| *frozen != requested)
        {
            return Err(DENIED);
        }
        assignments.insert(role, requested);
    }
    crate::app::process::native_launch::assign(&mut graph, Some(&assignments)).ok_or(INVALID)?;
    let plan = Plan::for_conversation(&graph, agent, user).ok_or(INVALID)?;
    if args.start_event_id.is_some_and(|s| s != plan.start) {
        return Err(INVALID);
    }
    let fields = graph["variables"]
        .as_array()
        .ok_or(DENIED)?
        .iter()
        .filter(|v| plan.selected_inputs().any(|name| v["name"] == *name))
        .cloned()
        .collect::<Vec<_>>();
    if fields.len() != plan.selected_inputs().count() {
        return Err(DENIED);
    }
    let mut issues = Map::new();
    let proposals = args.input.unwrap_or_default();
    let proposed_names = proposals.keys().cloned().collect();
    let proposed = collection::checked(&fields, proposals, args.typed_values, &mut issues)?;
    let fingerprint = hash(json!([
        round,
        id,
        message,
        attached,
        scope,
        definition,
        row.revision,
        graph
    ]));
    // A participant can correct the same draft from the execution screen.
    // Read the current values under the same identity and compare that exact
    // revision again at commit. A model reply must never undo a later edit.
    let observed = persistence::observe(tx, &prior, origin, agent, user, definition).await?;
    if observed
        .as_ref()
        .is_some_and(|o| o.definition_revision != row.revision)
    {
        return Err(DENIED);
    }
    let preparation = observed.as_ref().map_or(&prior, |o| &o.preparation);
    if let Some(previous) = preparation["issues"].as_object() {
        for (name, reason) in previous {
            if fields.iter().any(|field| field["name"] == *name) {
                issues.entry(name.clone()).or_insert_with(|| reason.clone());
            }
        }
    }
    let previous_values = observed.as_ref().map_or(&prior["values"], |o| &o.input);
    let mut previous = previous_values.as_object().cloned().unwrap_or_default();
    previous.retain(|name, _| fields.iter().any(|field| field["name"] == *name));
    let mut known = collection::checked(&fields, previous, true, &mut issues)?;
    for field in &fields {
        // The plan has validated each typed default. Its value may be
        // explicitly null, which is distinct from an absent declaration.
        if let Some(default) = field.get("default").filter(|v| v.get("value").is_some()) {
            known
                .entry(field["name"].as_str().ok_or(DENIED)?.to_owned())
                .or_insert(default.clone());
        }
    }
    let previous_sources = observed
        .as_ref()
        .map(|o| &o.sources)
        .or_else(|| prior.get("sources"));
    let run = prior["run_id"]
        .as_str()
        .map(|s| Uuid::parse_str(s).map_err(|_| DENIED))
        .transpose()?;
    let mut sources = collection::sources(tx, room, agent, user, run, &fields, &known).await?;
    collection::validate_sources(&fields, &mut known, &sources, previous_sources, &mut issues);
    let current = collection::references(&fields, &known);
    sources.retain(|uri, _| current.contains(uri));
    let mut attachments: Vec<String> = Vec::new();
    let mut choices = Vec::new();
    if fields.iter().any(collection::resource) {
        let mut seen = BTreeSet::new();
        let candidates: Vec<_> = prior["pending_attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(attached.iter().map(String::as_str))
            .filter(|uri| seen.insert(*uri))
            .map(str::to_owned)
            .collect();
        let live = crate::app::file_share::chat_attachments(tx, room, agent, user, &candidates)
            .await?
            .unwrap_or_default();
        for uri in candidates {
            if let Some(info) = live.get(&uri) {
                choices.push(
                    json!({"uri":uri,"name":info["name"],"media_type":info["media_type"],
                    "current_message":attached.contains(&uri)}),
                );
                attachments.push(uri);
            }
        }
    }
    let prompt=json!({"current_human_message":message,"attachments":choices,
        "current_run_revision":observed.as_ref().map(|o| o.revision),
        "previous_dossier": {"request":prior["request"],"launch_requested":prior["launch_requested"],
            "question":preparation["question"],"missing":preparation["missing"]},
        "workflow_id":row.workflow,"label":row.label,"declarations":fields,
        "known_values":known,"proposed_values":proposed,"issues":issues,"binding":fingerprint}).to_string();
    Ok(Inputs {
        agent,
        user,
        room,
        round,
        origin,
        definition,
        row,
        plan,
        graph,
        assignments,
        scope,
        fingerprint,
        prior,
        observed,
        fields,
        known,
        proposed,
        proposed_names,
        issues,
        attachments,
        sources,
        message,
        prompt,
    })
}

impl Inputs {
    pub(crate) async fn apply(
        mut self,
        tx: &mut Tx<'_>,
        decision: &Value,
        retrieved: &BTreeSet<String>,
    ) -> Result<Value, InferenceError> {
        if decision["action"] == "unrelated" {
            return Ok(json!({"status":"unrelated","started":false,"created":false}));
        }
        let cancel = decision["action"] == "cancel";
        if (!cancel && decision["action"] != "collect")
            || matches!(
                self.prior["status"].as_str(),
                Some("cancelled" | "launched")
            )
        {
            return Err(DENIED);
        }
        let requested = !cancel && decision["launch_requested"] == true;
        let single = !cancel && self.collect(tx, decision, retrieved).await?;
        let missing = self
            .plan
            .selected_inputs()
            .filter(|k| !self.known.contains_key(*k) || self.issues.contains_key(*k))
            .cloned()
            .collect::<Vec<_>>();
        let status = if cancel {
            "cancelled"
        } else if missing.is_empty() && self.issues.is_empty() && requested && single {
            "ready"
        } else {
            "collecting"
        };
        let question = if status == "collecting" {
            decision["question"].as_str().unwrap_or("")
        } else {
            ""
        };
        let revision = self.prior["revision"]
            .as_i64()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or(DENIED)?;
        let mut dossier = json!({"native_scope":self.scope,"definition":self.definition,"definition_revision":self.row.revision,
      "request":self.prior["request"].as_str().unwrap_or(&self.message),"last_round":self.round,"status":status,"launch_requested":requested,
      "single_launch":single,"values":self.known,"input_binding":self.fingerprint,"revision":revision,
      "sources":self.sources,"issues":self.issues,"missing":missing,"question":question,"searches":decision["searches"],"label":self.row.label,"workflow_id":self.row.workflow,
      "start_event_id":self.plan.start});
        let missing_resource = self.fields.iter().any(|field| {
            collection::resource(field)
                && field["name"].as_str().is_some_and(|name| {
                    !self.known.contains_key(name) || self.issues.contains_key(name)
                })
        });
        if !cancel && missing_resource {
            dossier["pending_attachments"] = json!(self.attachments);
        }
        if !self.assignments.is_empty() {
            dossier["actor_assignments"] = json!(self.assignments);
        }
        let created = self.prior["run_id"].is_null() && requested;
        if created || !self.prior["run_id"].is_null() {
            self.sync(tx, &mut dossier, created).await?;
        } else if !cancel {
            dossier["input_provenance"] = Value::Object(self.origins()?);
        }
        let receipt = json!({"status":status,"started":false,"created":created,"origin_round_id":self.origin,"workflow_id":self.row.workflow,"run_id":dossier["run_id"],
        "run_status":dossier["run_status"],"run_revision":dossier["synced_run_revision"],"input":self.known,"missing":missing,"issues":self.issues,"question":question,
        "searches":decision["searches"],"prepared":true,"launch_requested":requested,"start_event_id":self.plan.start,
        "required_inputs":self.fields.iter().filter(|v| missing.contains(&v["name"].as_str().unwrap_or_default().to_owned())).collect::<Vec<_>>(),
        "instruction":match status {
            "ready" => "No activity has started. If available, call process_start_conversation with this workflow_id and omit input.",
            "cancelled" => "Preparation cancelled. Do not start or ask for more input.",
            _ if missing.is_empty() => "No activity has started. Ask for explicit confirmation of one launch with these values.",
            _ if missing_resource => "No activity has started. Search authorized sources for missing files with file_search or file_list, then verify the exact URI with file_info. Supply matches to process_prepare. Ask only for unresolved fields or clarification between ambiguous matches. Never guess a URI or a value.",
            _ => "No activity has started. Ask only about the missing or invalid fields. Never guess a value."
        }});
        let mut receipts = if self.prior["last_round"] == json!(self.round) {
            self.prior["receipts"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        } else {
            vec![]
        };
        receipts.push(json!(hash(json!([receipt, self.sources]))));
        dossier["receipts"] = json!(receipts);
        self.save(tx, &dossier).await?;
        Ok(receipt)
    }
}

impl Inputs {
    pub(crate) async fn verify(
        &self,
        tx: &mut Tx<'_>,
        started: bool,
        receipt: &Value,
    ) -> Result<(), InferenceError> {
        if receipt["status"] == "unrelated" && !started {
            return Ok(());
        }
        if self.prior["input_binding"] != self.fingerprint
            || self.prior["last_round"] != json!(self.round)
            || (started
                && (self.prior["status"] != "launched"
                    || self.prior["values"] != json!(self.known)
                    || self.prior["run_id"] != receipt["run_id"]))
        {
            return Err(DENIED);
        }
        if !started {
            // A second preparation in the same round can supersede an earlier
            // result. Bind each result to the precise sources it disclosed.
            let values = receipt["input"].as_object().ok_or(DENIED)?;
            let uris = collection::references(&self.fields, values);
            let mut live: BTreeMap<_, _> = self
                .sources
                .iter()
                .filter(|(k, _)| uris.contains(*k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if live.len() != uris.len() {
                let run = self.prior["run_id"]
                    .as_str()
                    .map(|s| Uuid::parse_str(s).map_err(|_| DENIED))
                    .transpose()?;
                live = collection::sources(
                    tx,
                    self.room,
                    self.agent,
                    self.user,
                    run,
                    &self.fields,
                    values,
                )
                .await?;
            }
            if live.len() != uris.len() {
                return Err(DENIED);
            }
            let recorded = match self.prior["receipts"].as_array() {
                Some(items) => items.contains(&json!(hash(json!([receipt, live])))),
                None => {
                    self.prior["run_id"] == receipt["run_id"]
                        && self.prior["values"] == receipt["input"]
                        && self.prior["values"] == json!(self.known)
                }
            };
            if !recorded {
                return Err(DENIED);
            }
        }
        if !self.prior["run_id"].is_null() {
            // Mutable drafts are locked by observe(). Once launched the input
            // and its binding are frozen. Verify the committed receipt without
            // waiting on the worker, which can need this turn's Chat room to
            // recheck a file. Taking a run lock here inverts that lock order.
            let live=sqlx::query_scalar::<_,bool>("SELECT true FROM public.process_runs WHERE id=$1 AND launcher_agent_id=$2 AND requester_user_id=$3 AND process_id=$4 AND deleted_at IS NULL
      AND input @> $5::jsonb AND launch_snapshot->'native_dossier'=to_jsonb($6::uuid)
      AND launch_snapshot#>'{definition,graph}'=$7 AND (status<>'cancelled' OR $8)")
    .bind(serde_json::from_value::<Uuid>(self.prior["run_id"].clone()).map_err(|_|DENIED)?).bind(self.agent).bind(self.user).bind(self.definition).bind(&self.prior["values"]).bind(self.origin).bind(&self.graph).bind(self.prior["status"]=="cancelled")
    .fetch_optional(&mut **tx).await.map_err(storage)?;
            if live != Some(true) {
                return Err(DENIED);
            }
        }
        Ok(())
    }
}
