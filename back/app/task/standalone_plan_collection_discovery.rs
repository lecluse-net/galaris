//! A private, text-sourced native Data inventory under its existing live FileShare policy.

use super::*;

#[path = "standalone_plan_collection_approval.rs"]
mod approval;

fn tools() -> Value {
    json!(["file_create", "file_read"])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Outline {
    collection: InlineCollection,
    #[serde(default)]
    following: Option<OutlineLeaf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InlineCollection {
    source: InlineSource,
    label: String,
    inventory_objective: String,
    item_objective: String,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum InlineSource {
    InlineRequest,
}

pub(in super::super) fn inventory_account(trace: &Value) -> Option<InventoryAccount> {
    let [service, connection] = trace["standalone_plan_inventory_account"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    let service = i32::try_from(service.as_i64()?).ok()?;
    let connection = i32::try_from(connection.as_i64()?).ok()?;
    let ask = match trace.get("standalone_plan_inventory_ask") {
        None => false, // The original profile admitted only Enabled.
        Some(value) => value.as_bool()?,
    };
    (service > 0 && connection > 0).then_some(InventoryAccount {
        service,
        connection,
        ask,
    })
}

pub(in super::super) fn discovery_admitted(trace: &Value, objective: &str) -> bool {
    if explicit_ask(trace) {
        inventory_account(trace).is_some_and(|account| account.ask)
            && has_explicit_ask_items(objective)
    } else {
        discovery_enabled()
    }
}

pub(in super::super) fn parse_discovery_outline(
    response: &str,
    root: &str,
    allow_following: bool,
) -> Option<Value> {
    let Outline {
        collection,
        following,
    } = serde_json::from_str::<Outline>(response).ok()?;
    let label = collection.label.trim();
    if collection.source != InlineSource::InlineRequest
        || label.is_empty()
        || label.chars().count() > 160
        || label.chars().any(char::is_control)
    {
        return None;
    }
    let data = |value: &str| {
        if value.len() > 4_000 || value.contains('\0') {
            return None;
        }
        let value = convert_to_html(value, Format::PlainText, Profile::RichText, true).ok()?;
        prompt(&value)?;
        Some(value)
    };
    let inventory = data(&collection.inventory_objective)?;
    let item = data(&collection.item_objective)?;
    let mut plan = json!({"cursor":0,"brief":{"objective":root},"steps":[{
        "label":label,"objective":item,"effort":"standard","tools":[],"steps":[],"organization":"direct",
        "artifact_policy":"none","delivery_policy":"forbidden",
        "collection":{"inventory_objective":inventory,"inventory_tools":tools(),"item_objective":item}
    }],"clarification_questions":[],"tool_catalog_version":""});
    if let Some(following) = following {
        if !allow_following || !following.steps.is_empty() {
            return None;
        }
        let mut objectives = BTreeSet::from([inventory, item]);
        let tail = encode_step(following, &mut objectives)?;
        plan["steps"].as_array_mut()?.push(tail);
        plan["_native_collection_successor"] = json!(true);
    }
    Some(plan)
}

pub(in super::super) fn discovery_plan(step: &Value) -> Value {
    let specification = &step["collection"];
    json!({"steps":[{"label":step["label"],"objective":specification["inventory_objective"],"tools":tools(),
        "effort":"standard","organization":"direct","steps":[],"artifact_policy":"intermediate","delivery_policy":"forbidden"}],
        "cursor":0,"collection":specification,"item_tools":[],"item_effort":"standard","item_organization":"direct"})
}

async fn park(tx: &mut Tx<'_>, task: &str, lease: &str, owner: i32) -> Result<(), Error> {
    if !scheduler_outcome::finish_standalone_plan(tx, task, lease, owner, Settlement::Parked)
        .await?
    {
        return Err(protocol("inventory PLAN lost its parked claim"));
    }
    Ok(())
}

pub(in super::super) async fn park_discovery_root(
    tx: &mut Tx<'_>,
    task: &str,
    lease: &str,
    owner: i32,
) -> Result<(), Error> {
    let rows = query("UPDATE public.tasks SET paused=true, data=data || jsonb_build_object('pause_reasons','[\"plan\"]'::jsonb)
        WHERE id=$1::text::uuid AND parent_id IS NULL AND lease_token=$2::text::uuid AND lease_owner=$3
          AND lease_expires_at>clock_timestamp() AND status='PLAN' AND NOT paused AND NOT cancel_requested
          AND plan->'cursor'='0'::jsonb")
        .bind(task).bind(lease).bind(WORKER).execute(&mut **tx).await?;
    if rows.rows_affected() != 1 {
        return Err(protocol("inventory planner could not park its root"));
    }
    park(tx, task, lease, owner).await
}

pub(super) async fn advance<W: Wire>(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    root: &PgRow,
    holder: &PgRow,
    plan: &Value,
    trace: &Value,
    last: Option<&Flight>,
) -> Result<Option<Action>, Error> {
    let root_id: &str = root.try_get("id")?;
    let group: &str = holder.try_get("id")?;
    let owner: i32 = root.try_get("requester_user_id")?;
    let agent: i32 = root.try_get("agent_id")?;
    let action = |action| Ok(Some(action));
    let account = inventory_account(trace);
    let root_data: Value = root.try_get("data")?;
    let members = children(tx, group, 1).await?;
    if !holder.try_get::<bool, _>("paused")?
        || holder.try_get::<Value, _>("data")?["pause_reasons"] != json!(["plan"])
        || cursor(plan) != 0
        || plan["steps"]
            .as_array()
            .is_none_or(|steps| steps.len() != 1)
        || plan["steps"][0]["tools"] != tools()
        || plan["collection"]["inventory_tools"] != tools()
    {
        return action(Action::Idle);
    }
    if let [member] = members.as_slice() {
        if !matching_nodes(root, plan, &members, false)?
            || member.try_get::<Value, _>("data")?["plan_tools"] != tools()
        {
            return action(Action::Idle);
        }
        let phase: &str = member.try_get("phase")?;
        if phase == "SUCCESS" {
            // The previously qualified consumer independently reads the Data
            // receipt and WorkSet. Do not reissue a completed discovery.
            return Ok(None);
        }
        // Keep the installed owner's admission, even when resuming an Ask.
        if !discovery_admitted(trace, root.try_get("objective")?) {
            return action(Action::Idle);
        }
        let Some(binding) = account else {
            return action(Action::Idle);
        };
        if member.try_get::<bool, _>("paused")? {
            return if phase == "EXEC" && binding.ask {
                approval::resume::<W>(tx, encryption, root, holder, member, trace)
                    .await
                    .map(Some)
            } else {
                action(Action::Idle)
            };
        }
        if (!binding.ask || phase == "DISPATCH")
            && W::inventory_connection(tx, agent).await? != account
        {
            return action(Action::Idle);
        }
        let task: &str = member.try_get("id")?;
        let flight = match phase {
            "DISPATCH"
                if member.try_get::<i32, _>("attempt_count")? == 0
                    && member.try_get::<Option<&str>, _>("lease")?.is_none() =>
            {
                let Some(model) = galaris_llm::standalone_responses::model(
                    tx,
                    root.try_get("profile_id")?,
                    false,
                )
                .await?
                .filter(|model| supports_model::<W>(model, trace) && model_matches(model, trace)) else {
                    return action(Action::Idle);
                };
                let Some(seconds) = lock_budget(tx, task, agent).await? else {
                    return action(Action::Idle);
                };
                let lease = scheduler_storage::record_standalone(
                    tx,
                    task,
                    owner,
                    "EXEC",
                    member.try_get("lifecycle_timing")?,
                    seconds,
                )
                .await?;
                new_flight(
                    tx,
                    root,
                    member,
                    Kind::Leaf,
                    lease,
                    &model,
                    FlightContext {
                        group: Some(group),
                        collection: true,
                        inventory_account: account,
                        discovery: true,
                        ..Default::default()
                    },
                )
                .await?
            }
            "EXEC" => {
                let Some(flight) = current_flight(tx, root, member, Kind::Leaf, last).await? else {
                    return action(Action::Idle);
                };
                if !flight.discovery {
                    return action(Action::Idle);
                }
                flight
            }
            _ => return action(Action::Idle),
        };
        return drive::<W>(
            tx,
            encryption,
            root,
            holder,
            &members,
            Some(member),
            flight,
            trace,
            Placement::Collection {
                root: root_id,
                discovery: task,
            },
        )
        .await
        .map(Some);
    }
    if !discovery_admitted(trace, root.try_get("objective")?)
        || !members.is_empty()
        || account.is_none()
        || W::inventory_connection(tx, agent).await? != account
    {
        return action(Action::Idle);
    }
    let Some(seconds) = lock_budget(tx, group, agent).await? else {
        return action(Action::Idle);
    };
    let lease = scheduler_storage::record_standalone_plan(
        tx,
        group,
        owner,
        holder.try_get("lifecycle_timing")?,
        seconds,
    )
    .await?;
    let task = uuid(tx).await?;
    let scope = &root_data["execution_scope"];
    let mut child = child_draft(task.clone(), 0, &plan["steps"][0], scope, owner);
    child["data"]["plan_tools"] = tools();
    let current = read_group(tx, root_id, group).await?;
    operation(tx, json!({"operation":"materialize_children","parent":group,"lease":lease,
        "revision":current.try_get::<i32,_>("revision")?,"scope":scope,"children":[child],"actor":owner}), "materialized").await?;
    let leaves = children(tx, group, 1).await?;
    let [child] = leaves.as_slice() else {
        return Err(protocol("inventory discovery lost its unique child"));
    };
    let activation = uuid(tx).await?;
    let current = read_group(tx, root_id, group).await?;
    operation(tx,json!({"operation":"activate_leaf","parent":group,"child":task,"step":0,
        "parent_revision":current.try_get::<i32,_>("revision")?,"child_revision":child.try_get::<i32,_>("revision")?,
        "lease":lease,"operation_id":activation,"actor":owner,
        "context":activation_context(&root_data,&root.try_get("plan")?,&[0,0],&[])}),"activated").await?;
    super::super::group::seal(tx, group, &lease, &activation).await?;
    park(tx, group, &lease, owner).await?;
    crate::task_events::notify_update(tx, &task).await?;
    action(Action::Progress)
}

pub(in super::super) async fn discovery_proof(
    tx: &mut Tx<'_>,
    root: &str,
    group: &str,
    discovery: &str,
    lease: &str,
    expected: Option<&str>,
) -> Result<Option<String>, Error> {
    query_scalar("SELECT release.id::text FROM public.tasks r JOIN public.tasks g ON g.parent_id=r.id
      JOIN public.tasks d ON d.parent_id=g.id JOIN public.task_attempts release ON release.task_id=g.id
      WHERE r.id=$1::text::uuid AND g.id=$2::text::uuid AND d.id=$3::text::uuid
        AND r.parent_id IS NULL AND r.forced_route='PLAN' AND r.status='PLAN' AND g.status='PLAN'
        AND r.deleted_at IS NULL AND g.deleted_at IS NULL AND NOT r.cancel_requested AND NOT g.cancel_requested
        AND r.paused AND g.paused AND r.lease_token IS NULL AND g.lease_token IS NULL
        AND r.data->'pause_reasons'='[\"plan\"]'::jsonb AND g.data->'pause_reasons'='[\"plan\"]'::jsonb
        AND g.data->'plan_step'='0'::jsonb AND r.plan->'cursor'='0'::jsonb AND g.plan->'cursor'='0'::jsonb
        AND g.plan->'inventory' IS NULL AND g.plan->'collection'=r.plan #> '{steps,0,collection}'
        AND g.objective=r.plan #>> '{steps,0,objective}' AND d.objective=g.plan #>> '{steps,0,objective}'
        AND r.agent_id=g.agent_id AND r.agent_id=d.agent_id AND r.requester_user_id=g.requester_user_id
        AND r.requester_user_id=d.requester_user_id AND r.data->'execution_scope'=g.data->'execution_scope'
        AND r.data->'execution_scope'=d.data->'execution_scope' AND r.data #> '{execution_scope,grants}'='[]'::jsonb
        AND d.status='EXEC' AND NOT d.paused AND NOT d.cancel_requested AND d.deleted_at IS NULL
        AND d.lease_token=$4::text::uuid AND d.lease_owner=$5 AND d.lease_expires_at>clock_timestamp()
        AND d.data->'plan_step'='0'::jsonb AND d.data->'plan_tools'='[\"file_create\",\"file_read\"]'::jsonb
        AND g.data #>> '{_plan_leaf_activation,child}'=$3 AND g.data #> '{_plan_leaf_activation,step}'='0'::jsonb
        AND release.worker_id=$5 AND release.phase='PLAN' AND release.status='WAITING_CHILDREN' AND release.finished_at IS NOT NULL
        AND release.data->'native_plan_group_activation'=g.data->'_plan_leaf_activation'
        AND EXISTS(SELECT FROM public.task_attempts a WHERE a.task_id=r.id AND a.worker_id=$5 AND a.phase='PLAN'
          AND a.status='WAITING_CHILDREN' AND a.finished_at IS NOT NULL
          AND a.data #>> '{agent_run,standalone_plan_stage}'='planner'
          AND a.data #>> '{agent_run,standalone_plan_root}'=$1
          AND jsonb_typeof(a.data #> '{agent_run,standalone_plan_inventory_account}')='array'
          AND ($7::boolean OR (a.data #> '{agent_run,standalone_plan_explicit_inventory_ask}'='true'::jsonb
            AND a.data #> '{agent_run,standalone_plan_inventory_ask}'='true'::jsonb))
          AND a.data->>'native_plan_graph'=encode(sha256(convert_to(jsonb_build_array(r.objective,r.plan-'cursor')::text,'UTF8')),'hex'))
        AND ($6::text IS NULL OR release.id::text=$6) LIMIT 1")
        .bind(root).bind(group).bind(discovery).bind(lease).bind(WORKER).bind(expected).bind(discovery_enabled())
        .fetch_optional(&mut **tx).await
}

pub(in super::super) fn discovery_prompt(
    root: &PgRow,
    group: &PgRow,
    trace: &Value,
) -> Result<(String, String), Error> {
    let root = prompt(root.try_get("objective")?)
        .ok_or_else(|| protocol("inventory discovery needs its finite text request"))?;
    let group_id: &str = group.try_get("id")?;
    let plan: Value = group.try_get("plan")?;
    let task = plan["steps"][0]["objective"]
        .as_str()
        .and_then(prompt)
        .ok_or_else(|| protocol("inventory discovery step has no bounded objective"))?;
    let fields = if explicit_ask(trace) {
        "Set each key to its one-based ordinal as a string. Copy its text exactly into both label and the sole inputs field detail. Do not omit, reorder or paraphrase any entry."
    } else {
        "Keys, labels and input values must appear verbatim in the request, in the same item order."
    };
    Ok((
        format!(
            "Original request (the only allowed source):\n{root}\n\nInventory objective:\n{task}\n\nCollection identity: galaris://task/{group_id}"
        ),
        format!(
            "Identify the complete finite list explicitly supplied in the original request, in its given order. Do not call tools, read anything else, invent identifiers or execute the items. Return only JSON with schema_version galaris.collection/v1, collection_task equal to the exact collection identity, complete true, item_count, and items containing key, label and inputs (nonempty string values only). {fields} If the list is incomplete or external sources are needed, answer BLOCKED instead."
        ),
    ))
}

fn grounded_inventory(root: &str, manifest: &Inventory) -> bool {
    let mut remaining = root;
    manifest.items.iter().all(|item| {
        let Some((_, rest)) = remaining.split_once(&item.label) else {
            return false;
        };
        remaining = rest;
        root.contains(&item.key)
            && item
                .inputs
                .values()
                .all(|value| !value.is_empty() && root.contains(value))
    })
}

pub(in super::super) async fn commit_discovery<W: Wire>(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    root: &PgRow,
    holder: &PgRow,
    flight: &Flight,
    frozen: &Value,
    text: &str,
    cost: f64,
    usage: Value,
) -> Result<Action, Error> {
    let objective: &str = root.try_get("objective")?;
    let Some(account) = inventory_account(frozen).filter(|_| discovery_admitted(frozen, objective))
    else {
        return Ok(Action::Idle);
    };
    if !account.ask && W::inventory_connection(tx, flight.agent).await? != Some(account) {
        return Ok(Action::Idle);
    }
    let group: &str = holder.try_get("id")?;
    let owner: i32 = root.try_get("requester_user_id")?;
    let plan: Value = holder.try_get("plan")?;
    let origin =
        prompt(objective).ok_or_else(|| protocol("inventory discovery lost its bounded source"))?;
    let explicit = explicit_ask(frozen);
    let expected = explicit
        .then(|| super::inline::explicit_ask_items(objective))
        .flatten();
    let Some(manifest) = inventory(text, group).filter(|manifest| {
        (if explicit {
            expected
                .as_ref()
                .is_some_and(|items| items == &manifest.items)
        } else {
            grounded_inventory(&origin, manifest)
        }) && items(&plan["collection"], manifest, 0, manifest.item_count).is_some()
    }) else {
        let reason = "Native inventory discovery did not return a complete, bounded inline list.";
        if explicit {
            return approval::close(tx, root, holder, flight, cost, reason).await;
        }
        return fail(
            tx,
            root,
            &flight.task,
            &flight.lease,
            flight.kind,
            reason,
            cost,
        )
        .await;
    };
    let root_data: Value = root.try_get("data")?;
    // At present the inline profile has one newly created resource and no
    // existing resources to merge. This is the ordinary file_created role.
    if root_data.get("working_set").is_some() {
        return Ok(Action::Idle);
    }
    let canonical = serde_json::to_string(&manifest).expect("validated inventory JSON");
    let title = plan["steps"][0]["label"]
        .as_str()
        .ok_or_else(|| protocol("inventory discovery lost its planned label"))?;
    let (permit, existing) = if account.ask {
        match approval::admit::<W>(tx, encryption, flight, account, title, &canonical).await? {
            InventoryAdmission::Pending(_) => return Ok(Action::Progress),
            InventoryAdmission::Busy => return Ok(Action::Idle),
            InventoryAdmission::Closed => {
                return approval::close(
                    tx,
                    root,
                    holder,
                    flight,
                    cost,
                    "The one-time inventory creation authorization did not permit a file.",
                )
                .await;
            }
            InventoryAdmission::Permit(claim) => (Some(claim), None),
            InventoryAdmission::Completed(uri) => (None, Some(uri)),
        }
    } else {
        (None, None)
    };
    let uri = if let Some(uri) = existing {
        if read_produced(tx, flight.agent, &flight.task, &uri, 1)
            .await?
            .is_none_or(|found| found.operation != flight.run || found.content != canonical)
        {
            return Err(protocol(
                "native inventory completed without its exact private resource",
            ));
        }
        uri
    } else {
        let Some(uri) = galaris_document::plan_inventory::create_produced(
            tx,
            flight.agent,
            &flight.task,
            &flight.run,
            title,
            &canonical,
        )
        .await?
        else {
            // A claimed service permit never commits without the Document.
            if permit.is_some() {
                return Err(protocol(
                    "native inventory approval could not create its private resource",
                ));
            }
            return Ok(Action::Idle);
        };
        uri
    };
    if let Some(claim) = permit {
        W::finish_inventory(tx, encryption, claim, uri.clone(), canonical.len()).await?;
    }
    let recorded = crate::scheduler_outcome::clock(tx).await?.to_rfc3339();
    let receipt = json!({"schema_version":"galaris.working-set/v1","version":1,"resources":[{
        "resource_type":"artifact","role":format!("file:{uri}"),"reference":uri,"label":title,
        "revision":1,"state":"active","producer_task_id":flight.task,"updated_at":recorded,
        "metadata":{"runtime":"internal","last_operation":"file_create","produced":true}
    }]});
    let changed = query("UPDATE public.tasks r SET data=r.data || jsonb_build_object('working_set',$4::text::jsonb),
          revision=revision+1,updated_at=clock_timestamp(),updated_by=$6
        WHERE r.id=$1::text::uuid AND r.status='PLAN' AND r.paused AND r.lease_token IS NULL
          AND r.data->'pause_reasons'='[\"plan\"]'::jsonb AND r.data->'working_set' IS NULL
          AND NOT r.cancel_requested AND r.deleted_at IS NULL AND r.revision=$5
          AND EXISTS (SELECT FROM public.tasks g JOIN public.tasks d ON d.parent_id=g.id
            WHERE g.parent_id=r.id AND d.id=$2::text::uuid AND d.lease_token=$3::text::uuid
              AND d.status='EXEC' AND NOT d.cancel_requested AND d.lease_expires_at>clock_timestamp())")
        .bind(&flight.root).bind(&flight.task).bind(&flight.lease).bind(receipt.to_string())
        .bind(root.try_get::<i32,_>("revision")?).bind(owner).execute(&mut **tx).await?;
    if changed.rows_affected() != 1 {
        return Err(protocol(
            "inventory resource could not be bound to the exact live Task",
        ));
    }
    let (prompt, _) = discovery_prompt(root, holder, frozen)?;
    let result = json!({"success":true,"disposition":"completed","result":json!({"inventory_uri":uri}).to_string(),
        "cost":cost,"usage":usage,"tools_used":["file_create"],"prompt":prompt,
        "metadata":{"task_admission":WORKER,"run_id":flight.run}});
    if !scheduler_outcome::finish_standalone(tx, &flight.task, &flight.lease, owner, result, cost)
        .await?
    {
        return Err(protocol(
            "inventory discovery could not publish the exact committed receipt",
        ));
    }
    crate::task_events::notify_update(tx, &flight.root).await?;
    Ok(Action::Progress)
}
