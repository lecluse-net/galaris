//! Finite non-interrupting boundary cycles on a duration-only scope.
//! Each gateway consumes one arrival per incoming flow, in FIFO order.
use super::*;
use serde_json::json;

use chrono::{DateTime, Utc};
use timers::Deadline;

pub(in crate::app::process) struct Schedule {
    pub start: String,
    pub scope: String,
    pub finish: String,
    pub timer: String,
    pub inner_start: Option<String>,
    pub inner_end: Option<String>,
    duration: BTreeMap<String, Value>,
    cycles: BTreeMap<String, String>,
    pub joins: BTreeMap<String, Vec<String>>,
    pub branches: BTreeMap<String, Vec<(String, String)>>,
}

impl Schedule {
    pub fn deadline(&self, anchor: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match timers::due(&self.duration, &Value::Null, anchor)? {
            Deadline::At(at) => Some(at),
            Deadline::Exhausted => None,
        }
    }

    /// The persisted counts, not a materialized list of all repetitions,
    /// determine the next occurrence. Resolve simultaneous firings by id.
    pub fn next(&self, anchor: DateTime<Utc>, until: DateTime<Utc>, counts: &BTreeMap<String, i64>)
        -> Option<Option<(DateTime<Utc>, &str)>>
    {
        let mut next = None;
        for (key, cycle) in &self.cycles {
            let count = counts.get(key).copied().unwrap_or_default();
            if let Deadline::At(due) = timers::firing(cycle, anchor, count)?
                && due < until && next.is_none_or(|(time,_)| due < time)
            {
                next = Some((due, key.as_str()));
            }
        }
        Some(next)
    }
}

/// A constant elapsed period can prove that a parallel join will strand
/// tokens. Calendar periods and absolute dates depend on the actual start.
fn repetitions(raw: &str, duration: u128) -> Option<u128> {
    let (repeat, period) = raw.strip_prefix('R')?.split_once('/')?;
    let (0, micros) = timers::duration_parts(period)? else {return None};
    let available = duration.saturating_sub(1).checked_div(micros)?;
    Some(repeat.parse::<u128>().unwrap_or(available).min(available))
}

fn empty_graph() -> Value {
    json!({"schema_version":"galaris.bpmn/v1","token_semantics":"bpmn","execution_agent_id":null,
        "actors":[],"variables":[],"nodes":[],"flows":[]})
}

fn node(el: &Element, kind: &str) -> Option<Value> {
    Some(json!({"id":el.id()?,"kind":kind,"title":el.attr("name").unwrap_or(""),
        "config":{},"x":0.0,"y":0.0,"body":null,"inputs":[],"outputs":[]}))
}

fn plain_event(el: &Element) -> bool {
    el.items.iter().all(|child| documentation(child) || flow_index(child))
}

fn read_timer(el: &Element, kind: &str) -> Option<Value> {
    let mut definitions = el.items.iter().filter(|item| !documentation(item) && !flow_index(item));
    let definition = definitions.next()?;
    if definitions.next().is_some() {return None}
    let mut config = BTreeMap::new();
    timers::read(definition, &mut config)?;
    let mut item = node(el, kind)?;
    item["config"] = json!(config);
    Some(item)
}

pub(super) fn compile(xml: &str) -> Option<Value> {
    if !xml.contains("timeCycle") { return None }
    let root = prepared_root(xml)?;
    let [process, rest @ ..] = root.items.as_slice() else { return None };
    if !process.is(BPMN, "process") || !process.only(&["id","name","isExecutable"])
        || !matches!(process.attr("isExecutable"), Some("true" | "1"))
        || !process.quiet() {
        return None;
    }
    let mut positions = BTreeMap::new();
    if let [diagram] = rest {
        let [plane] = diagram.items.as_slice() else { return None };
        if !diagram.is(DIAGRAM,"BPMNDiagram") || !plane.is(DIAGRAM,"BPMNPlane")
            || plane.attr("bpmnElement")? != process.id()? { return None }
        for shape in &plane.items {
            if shape.is(DIAGRAM,"BPMNEdge") { continue }
            let [bounds] = shape.items.as_slice() else { return None };
            if !shape.is(DIAGRAM,"BPMNShape") || !bounds.is(COORDINATES,"Bounds") { return None }
            positions.insert(shape.attr("bpmnElement")?, (number(bounds,"x")?, number(bounds,"y")?));
        }
    } else if !rest.is_empty() { return None }
    let place = |n: &mut Value| -> Option<()> {
        if let Some((x,y)) = positions.get(n["id"].as_str()?) {
            n["x"] = json!(x);
            n["y"] = json!(y);
        }
        Some(())
    };
    let mut graph = empty_graph();
    let mut attachments = Vec::new();
    for el in process.items.iter().filter(|item| !documentation(item)) {
        if el.ns != BPMN || !el.quiet() { return None }
        let plain = el.only(&["id","name"]);
        let mut item = match el.name.as_str() {
            "startEvent" if plain && plain_event(el) => node(el, "start")?,
            "endEvent" if plain && plain_event(el) => node(el, "end")?,
            "subProcess" if plain => {
                let mut scope = node(el,"subprocess")?;
                let mut body = empty_graph();
                for child in el.items.iter().filter(|item| !documentation(item) && !flow_index(item)) {
                    if child.ns != BPMN || !child.quiet() {return None}
                    if child.is(BPMN, "sequenceFlow") && child.leaf() && child.only(&["id","name","sourceRef","targetRef"]) {
                        body["flows"].as_array_mut()?.push(json!({"id":child.id()?,"source":child.attr("sourceRef")?,
                            "target":child.attr("targetRef")?,"condition":null}));
                        continue;
                    }
                    if !child.only(&["id","name"]) {return None}
                    let mut inner = match child.name.as_str() {
                        "intermediateCatchEvent" => read_timer(child, "timer")?,
                        "startEvent" if plain_event(child) => node(child, "start")?,
                        "endEvent" if plain_event(child) => node(child, "end")?,
                        _ => return None,
                    };
                    place(&mut inner)?;
                    body["nodes"].as_array_mut()?.push(inner);
                }
                scope["body"] = body;
                scope
            }
            "boundaryEvent" if el.only(&["id","name","attachedToRef","cancelActivity"])
                && matches!(el.attr("cancelActivity"), Some("false" | "0")) => {
                let mut boundary = read_timer(el, "timer_boundary")?;
                boundary["cancel_activity"] = json!(false);
                attachments.push(json!({"id":format!("_attach_{}",el.id()?),"source":el.attr("attachedToRef")?,
                    "target":el.id()?,"condition":null}));
                boundary
            }
            "parallelGateway" if plain_event(el) && el.only(&["id","name","gatewayDirection"])
                && matches!(el.attr("gatewayDirection"),None | Some("Mixed" | "Unspecified" | "Converging" | "Diverging")) => node(el, "parallel")?,
            "sequenceFlow" if el.leaf() && el.only(&["id","name","sourceRef","targetRef"]) => {
                graph["flows"].as_array_mut()?.push(json!({"id":el.id()?,"source":el.attr("sourceRef")?,
                    "target":el.attr("targetRef")?,"condition":null}));
                continue;
            }
            _ => return None,
        };
        place(&mut item)?;
        graph["nodes"].as_array_mut()?.push(item);
    }
    graph["flows"].as_array_mut()?.extend(attachments);
    parse(&graph)?;
    Some(graph)
}

pub(in crate::app::process) fn parse(graph: &Value) -> Option<Schedule> {
    let nodes = graph["nodes"].as_array()?;
    if !nodes.iter().any(|n| n["kind"] == "timer_boundary") { return None }
    let flows = graph["flows"].as_array()?;
    let only = |kind: &str| {
        let mut found = nodes.iter().filter(|n| n["kind"] == kind);
        let one = found.next()?;
        found.next().is_none().then_some(one)
    };
    let start = only("start")?["id"].as_str()?;
    let scope = only("subprocess")?;
    let activity = scope["id"].as_str()?;
    let body = &scope["body"];
    let timer = body["nodes"].as_array()?.iter().find(|node| node["kind"] == "timer")?;
    let duration = serde_json::from_value(timer["config"].clone()).ok()?;
    let (tag, text) = timers::expression(&timer["config"])?;
    if !matches!(tag, "timeDuration" | "timeDate") || timer["config"]["date_variable"].is_string() {
        return None;
    }
    let elapsed = timers::duration_parts(&text).filter(|(months,_)| *months == 0).map(|(_,us)| us);
    let mut ids = HashSet::new();
    for item in nodes.iter().chain(flows).chain(body["nodes"].as_array()?).chain(body["flows"].as_array()?) {
        let id = item["id"].as_str()?;
        if !valid_id(id) || !ids.insert(id) { return None }
    }
    // A plain timer is also valid inside a chain with explicit start/end.
    let mut inner: BTreeMap<_,_> = BTreeMap::new();
    for f in body["flows"].as_array()? {
        if !f["condition"].is_null() || inner.insert(f["source"].as_str()?, f["target"].as_str()?).is_some() { return None }
    }
    let (mut inner_start, mut inner_end) = (None, None);
    for n in body["nodes"].as_array()? {
        match n["kind"].as_str()? {
            "timer" if n["id"] == timer["id"] => (),
            "start" if inner.remove(n["id"].as_str()?) == Some(timer["id"].as_str()?) && inner_start.is_none() => inner_start = Some(n["id"].as_str()?.to_owned()),
            "end" if inner.remove(timer["id"].as_str()?) == Some(n["id"].as_str()?) => inner_end = Some(n["id"].as_str()?.to_owned()),
            _ => return None,
        }
    }
    if !inner.is_empty() {return None}
    let mut cycles = BTreeMap::new();
    let mut joins: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut branches: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut ends = HashSet::new();
    for n in nodes {
        let id = n["id"].as_str()?;
        match n["kind"].as_str()? {
            "start" | "subprocess" => (),
            "parallel" => {joins.insert(id.to_owned(), Vec::new());}
            "timer_boundary" if n["cancel_activity"] == false => {
                let ("timeCycle", cycle) = timers::expression(&n["config"])? else {return None};
                cycles.insert(id.to_owned(), cycle);
            }
            "end" => {ends.insert(id);}
            _ => return None,
        }
    }
    let mut entry = false;
    let mut finish = None;
    let mut attached = HashSet::new();
    let mut reached = HashSet::new();
    for f in flows {
        if !f["condition"].is_null() {return None}
        let (source, target) = (f["source"].as_str()?, f["target"].as_str()?);
        if source == start && target == activity && !entry {
            entry = true;
        } else if source == activity && cycles.contains_key(target) && attached.insert(target) {
            continue;
        } else if source == activity && ends.contains(target) && finish.is_none() {
            finish = Some(target.to_owned());
            reached.insert(target);
        } else if cycles.contains_key(source) && let Some(inputs) = joins.get_mut(target) {
            inputs.push(source.to_owned());
        } else if (cycles.contains_key(source) || joins.contains_key(source)) && ends.contains(target) {
            reached.insert(target);
            branches.entry(source.to_owned()).or_default().push((f["id"].as_str()?.to_owned(), target.to_owned()));
        } else { return None }
    }
    if !entry || attached.len() != cycles.len() || ends != reached { return None }
    let mut routed = HashSet::new();
    for (key, inputs) in &mut joins {
        if inputs.is_empty() || !branches.contains_key(key) {return None}
        inputs.sort();
        routed.extend(inputs.iter());
        let mut counts = inputs.iter().filter_map(|id| repetitions(&cycles[id], elapsed?));
        if let Some(first) = counts.next() && counts.any(|count| count != first) {return None}
    }
    if cycles.keys().any(|id| !routed.contains(id) && !branches.contains_key(id)) {return None}
    Some(Schedule { start:start.into(),scope:activity.into(),finish:finish?,timer:timer["id"].as_str()?.into(),
        duration,cycles,joins,branches,inner_start,inner_end })
}

fn escape(text: &str) -> String {
    text.replace('&',"&amp;").replace('<',"&lt;").replace('"',"&quot;")
        .replace('\n',"&#10;").replace('\t',"&#9;").replace('\r',"&#13;")
}

pub(in crate::app::process) fn write(code: &str, graph: &Value, namespace: Option<&str>) -> Option<String> {
    let schedule = parse(graph)?;
    let ns = escape(namespace.unwrap_or(GALARIS));
    let mut xml = format!(r#"<definitions xmlns="{BPMN}" xmlns:di="{DIAGRAM}" xmlns:dc="{COORDINATES}" targetNamespace="{ns}"><process id="{code}" isExecutable="true">"#);
    let mut shapes = String::new();
    let mut position = |n: &Value| -> Option<()> {
        let id = n["id"].as_str()?;
        let (x,y) = (n["x"].as_f64()?, n["y"].as_f64()?);
        shapes.push_str(&format!(r#"<di:BPMNShape id="_shape_{id}" bpmnElement="{id}"><dc:Bounds x="{x}" y="{y}" width="160" height="70"/></di:BPMNShape>"#));
        Some(())
    };
    for n in graph["nodes"].as_array()? {
        position(n)?;
        let id = n["id"].as_str()?;
        let title = escape(n["title"].as_str()?);
        let attrs = format!(r#"id="{id}" name="{title}""#);
        xml.push_str(&match n["kind"].as_str()? {
            "start" => format!("<startEvent {attrs}/>"),
            "end" => format!("<endEvent {attrs}/>"),
            "parallel" => format!(r#"<parallelGateway {attrs} gatewayDirection="Mixed"/>"#),
            "subprocess" => {
                let mut xml = format!("<subProcess {attrs}>");
                for child in n["body"]["nodes"].as_array()? {
                    position(child)?;
                    let label = escape(child["title"].as_str()?);
                    let attrs = format!(r#"id="{}" name="{label}""#,child["id"].as_str()?);
                    xml.push_str(&match child["kind"].as_str()? {
                        "start" => format!("<startEvent {attrs}/>"),
                        "end" => format!("<endEvent {attrs}/>"),
                        "timer" => {
                            let (tag,text) = timers::expression(&child["config"])?;
                            format!("<intermediateCatchEvent {attrs}><timerEventDefinition><{tag}>{}</{tag}></timerEventDefinition></intermediateCatchEvent>",escape(&text))
                        }
                        _ => return None,
                    });
                }
                for f in n["body"]["flows"].as_array()? {
                    xml.push_str(&format!(r#"<sequenceFlow id="{}" sourceRef="{}" targetRef="{}"/>"#,
                        f["id"].as_str()?,f["source"].as_str()?,f["target"].as_str()?));
                }
                xml.push_str("</subProcess>");
                xml
            }
            "timer_boundary" => format!(r#"<boundaryEvent {attrs} attachedToRef="{}" cancelActivity="false"><timerEventDefinition><timeCycle>{}</timeCycle></timerEventDefinition></boundaryEvent>"#,
                schedule.scope, escape(n["config"]["time_cycle"].as_str()?)),
            _ => return None,
        });
    }
    for f in graph["flows"].as_array()? {
        if f["source"] == schedule.scope && f["target"] != schedule.finish { continue }
        xml.push_str(&format!(r#"<sequenceFlow id="{}" sourceRef="{}" targetRef="{}"/>"#,
            f["id"].as_str()?,f["source"].as_str()?,f["target"].as_str()?));
    }
    xml.push_str(&format!(r#"</process><di:BPMNDiagram id="_diagram"><di:BPMNPlane id="_plane" bpmnElement="{code}">{shapes}</di:BPMNPlane></di:BPMNDiagram></definitions>"#));
    // JSON distinguishes 1 from 1.0; browser layout coordinates do not.
    let mut normalized = graph.clone();
    fn coordinates(graph: &mut Value) -> Option<()> {
        for n in graph["nodes"].as_array_mut()? {
            for axis in ["x","y"] { n[axis] = json!(n[axis].as_f64()?); }
            if !n["body"].is_null() { coordinates(&mut n["body"])?; }
        }
        Some(())
    }
    coordinates(&mut normalized)?;
    (compile(&xml)? == normalized).then_some(xml)
}

#[test]
fn cycles_scale_without_expansion_and_reject_stranded_arrivals() {
    let source = format!(r#"<definitions xmlns="{BPMN}" targetNamespace="urn:synthetic:cycles">
        <process id="p" isExecutable="true">
        <startEvent id="begin"/>
        <subProcess id="scope"><intermediateCatchEvent id="deadline"><timerEventDefinition>
        <timeDuration>PT10S</timeDuration></timerEventDefinition></intermediateCatchEvent></subProcess>
        <boundaryEvent id="fast" attachedToRef="scope" cancelActivity="false">
        <timerEventDefinition><timeCycle>R2/PT1S</timeCycle></timerEventDefinition></boundaryEvent>
        <boundaryEvent id="slow" attachedToRef="scope" cancelActivity="false">
        <timerEventDefinition><timeCycle>R2/PT4S</timeCycle></timerEventDefinition></boundaryEvent>
        <parallelGateway id="sync" gatewayDirection="Mixed"/>
        <endEvent id="a"/><endEvent id="b"/><endEvent id="c"/>
        <sequenceFlow id="entry" sourceRef="begin" targetRef="scope"/>
        <sequenceFlow id="exit" sourceRef="scope" targetRef="a"/>
        <sequenceFlow id="left" sourceRef="fast" targetRef="sync"/>
        <sequenceFlow id="right" sourceRef="slow" targetRef="sync"/>
        <sequenceFlow id="one" sourceRef="sync" targetRef="b"/>
        <sequenceFlow id="two" sourceRef="sync" targetRef="c"/>
        </process></definitions>"#);
    let mut graph = compile(&source).unwrap();
    graph["nodes"][2]["title"] = json!("Short & frequent");
    let xml = write("saved", &graph, Some("urn:synthetic:cycles")).unwrap();
    let reopened = compile(&xml).unwrap();
    assert_eq!(graph, reopened);
    let start = DateTime::from_timestamp(0,0).unwrap();
    let schedule = parse(&reopened).unwrap();
    let mut counts = BTreeMap::new();
    let until = schedule.deadline(start).unwrap();
    let mut times = Vec::new();
    while let Some((at,key)) = schedule.next(start,until,&counts).unwrap() {
        times.push(at.timestamp());
        *counts.entry(key.to_owned()).or_default() += 1;
    }
    assert_eq!(times, [1,2,4,8]);
    let wide = (0..130).map(|id| format!(r#"<endEvent id="e{id}"/><sequenceFlow id="g{id}" sourceRef="sync" targetRef="e{id}"/>"#)).collect::<String>();
    let large = source.replace("PT10S","P730D").replace("R2/PT1S","R/PT0.001S")
        .replace("R2/PT4S","R9999999999999999999999999/PT0.001S")
        .replace(r#" gatewayDirection="Mixed""#, "")
        .replace("</process>",&format!("{wide}</process>"));
    let large = parse(&compile(&large).unwrap()).unwrap();
    let deadline = large.deadline(start).unwrap();
    let cursor = BTreeMap::from([("fast".to_owned(),4_000_000_000),("slow".to_owned(),4_000_000_000)]);
    assert_eq!(large.next(start,deadline,&cursor).unwrap().unwrap().0.timestamp_millis(),4_000_000_001);
    assert_eq!(large.branches["sync"].len(),132);
    let dated = source.replace("PT10S","PT63072000S")
        .replace("R2/PT1S","R2/1970-01-31T02:00:00+02:00/P1M")
        .replace("R2/PT4S","R2/P1M")
        .replace(r#"<intermediateCatchEvent id="deadline">"#,r#"<startEvent id="s"/><sequenceFlow id="f" sourceRef="s" targetRef="deadline"/><intermediateCatchEvent id="deadline">"#)
        .replace("</subProcess>",r#"<endEvent id="e"/><sequenceFlow id="h" sourceRef="deadline" targetRef="e"/></subProcess>"#);
    let graph = compile(&dated).unwrap();
    let dated = parse(&graph).unwrap();
    assert_eq!(dated.next(start,dated.deadline(start).unwrap(),&BTreeMap::new()).unwrap().unwrap().0.timestamp(),30*86400);
    assert!(write("saved",&graph,None).is_some());
    assert!(compile(&source.replace("PT4S","PT5S")).is_none());
    assert!(compile(&source.replace("R2/", "R/")).is_none());
    assert!(compile(&source.replace("cancelActivity=\"false\"", "cancelActivity=\"true\"")).is_none());
}
