//! Finite non-interrupting boundary cycles on a duration-only scope.
//! Each gateway consumes one arrival per incoming flow, in FIFO order.
use super::*;
use serde_json::json;

pub(in crate::app::process) struct Schedule {
    pub start: String,
    pub scope: String,
    pub finish: String,
    pub timer: String,
    pub duration: i64,
    pub gateway: String,
    pub arrivals: Vec<(i64, String)>,
    pub branches: Vec<(String, String)>,
    pub inputs: usize,
}

fn empty_graph() -> Value {
    json!({"schema_version":"galaris.bpmn/v1","token_semantics":"bpmn","execution_agent_id":null,
        "actors":[],"variables":[],"nodes":[],"flows":[]})
}

fn node(el: &Element, kind: &str) -> Option<Value> {
    Some(json!({"id":el.id()?,"kind":kind,"title":el.attr("name").unwrap_or(""),
        "config":{},"x":0.0,"y":0.0,"body":null,"inputs":[],"outputs":[]}))
}

fn read_timer(el: &Element, kind: &str) -> Option<Value> {
    let [definition] = el.items.as_slice() else { return None };
    let mut config = BTreeMap::new();
    timers::read(definition, &mut config)?;
    let mut item = node(el, kind)?;
    item["config"] = json!(config);
    Some(item)
}

pub(super) fn compile(xml: &str) -> Option<Value> {
    if !xml.contains("timeCycle") { return None }
    let root = prepared_root(xml)?;
    root.attr("targetNamespace").filter(|ns| !ns.is_empty())?;
    let [process, rest @ ..] = root.items.as_slice() else { return None };
    if !process.is(BPMN, "process") || !process.only(&["id","name","isExecutable"])
        || !matches!(process.attr("isExecutable"), Some("true" | "1"))
        || !process.quiet() || process.items.len() > 128 {
        return None;
    }
    let mut positions = BTreeMap::new();
    if let [diagram] = rest {
        let [plane] = diagram.items.as_slice() else { return None };
        if !diagram.is(DIAGRAM,"BPMNDiagram") || !plane.is(DIAGRAM,"BPMNPlane")
            || plane.attr("bpmnElement")? != process.id()? { return None }
        for shape in &plane.items {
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
    for el in &process.items {
        if el.ns != BPMN || !el.quiet() { return None }
        let plain = el.only(&["id","name"]);
        let mut item = match el.name.as_str() {
            "startEvent" if plain && el.leaf() => node(el, "start")?,
            "endEvent" if plain && el.leaf() => node(el, "end")?,
            "subProcess" if plain => {
                let [timer] = el.items.as_slice() else { return None };
                if !timer.is(BPMN, "intermediateCatchEvent") || !timer.only(&["id","name"]) || !timer.quiet() { return None }
                let mut scope = node(el, "subprocess")?;
                let mut inner = read_timer(timer, "timer")?;
                place(&mut inner)?;
                scope["body"] = empty_graph();
                scope["body"]["nodes"] = json!([inner]);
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
            "parallelGateway" if el.leaf() && el.only(&["id","name","gatewayDirection"])
                && el.attr("gatewayDirection") == Some("Mixed") => node(el, "parallel")?,
            "sequenceFlow" if el.leaf() && el.only(&["id","sourceRef","targetRef"]) => {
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
    if nodes.len() > 64 || !nodes.iter().any(|n| n["kind"] == "timer_boundary") { return None }
    let flows = graph["flows"].as_array()?;
    let only = |kind: &str| {
        let mut found = nodes.iter().filter(|n| n["kind"] == kind);
        let one = found.next()?;
        found.next().is_none().then_some(one)
    };
    let start = only("start")?["id"].as_str()?;
    let scope = only("subprocess")?;
    let activity = scope["id"].as_str()?;
    let [timer] = scope["body"]["nodes"].as_array()?.as_slice() else { return None };
    let duration = timer["config"]["delay_seconds"].as_i64().filter(|s| (1..=31_536_000).contains(s))?;
    let gateway = only("parallel")?["id"].as_str()?;
    let mut ids = HashSet::new();
    for item in nodes.iter().chain(flows).chain([timer]) {
        let id = item["id"].as_str()?;
        if !valid_id(id) || !ids.insert(id) { return None }
    }
    let mut edges = BTreeMap::new();
    for f in flows {
        if !f["condition"].is_null() || edges.insert((f["source"].as_str()?,f["target"].as_str()?), f["id"].as_str()?).is_some() { return None }
    }
    edges.remove(&(start,activity))?;
    let mut arrivals = Vec::new();
    let mut branches = Vec::new();
    let mut finish = None;
    let mut inputs = 0;
    for n in nodes {
        let id = n["id"].as_str()?;
        match n["kind"].as_str()? {
            "start" | "parallel" | "subprocess" => (),
            "timer_boundary" if n["cancel_activity"] == false => {
                edges.remove(&(activity,id))?;
                edges.remove(&(id,gateway))?;
                let (repeat, period) = n["config"]["time_cycle"].as_str()?.strip_prefix('R')?.split_once("/PT")?;
                let repeat = repeat.parse::<i64>().ok().filter(|n| (1..=64).contains(n))?;
                let period = period.strip_suffix('S')?.parse::<i64>().ok().filter(|n| (1..=31_536_000).contains(n))?;
                for ordinal in 1..=repeat {
                    let at = period * ordinal;
                    if at < duration { arrivals.push((at, id.to_owned())) }
                }
                inputs += 1;
            }
            "end" => {
                if let Some(flow) = edges.remove(&(gateway,id)) {
                    branches.push((flow.to_owned(),id.to_owned()));
                } else {
                    edges.remove(&(activity,id))?;
                    if finish.replace(id.to_owned()).is_some() { return None }
                }
            }
            _ => return None,
        }
    }
    if !edges.is_empty() || inputs < 2 || branches.len() < 2 || arrivals.len() > 256 { return None }
    // A stranded token at the join would prevent a normal end.
    let mut counts = BTreeMap::new();
    for (_, id) in &arrivals { *counts.entry(id).or_insert(0usize) += 1; }
    if counts.len() != inputs || counts.values().any(|n| *n * inputs != arrivals.len())
        || arrivals.len() / inputs * branches.len() > 512 { return None }
    arrivals.sort();
    Some(Schedule { start:start.into(),scope:activity.into(),finish:finish?,timer:timer["id"].as_str()?.into(),
        duration,gateway:gateway.into(),arrivals,branches,inputs })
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
                let t = &n["body"]["nodes"][0];
                position(t)?;
                let label = escape(t["title"].as_str()?);
                format!(r#"<subProcess {attrs}><intermediateCatchEvent id="{}" name="{label}"><timerEventDefinition><timeDuration>PT{}S</timeDuration></timerEventDefinition></intermediateCatchEvent></subProcess>"#,schedule.timer,schedule.duration)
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
fn bounded_cycles_survive_edit_and_reject_stranded_arrivals() {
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
    assert_eq!(parse(&reopened).unwrap().arrivals.iter().map(|(at,_)| *at).collect::<Vec<_>>(), [1,2,4,8]);
    assert!(compile(&source.replace("PT4S","PT5S")).is_none());
    assert!(compile(&source.replace("R2/", "R/")).is_none());
    assert!(compile(&source.replace("cancelActivity=\"false\"", "cancelActivity=\"true\"")).is_none());
}
