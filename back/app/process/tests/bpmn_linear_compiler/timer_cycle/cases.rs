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
