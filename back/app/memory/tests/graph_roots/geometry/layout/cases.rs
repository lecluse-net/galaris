#[test]
fn graph_roots_hemispheres_preserve_parent_and_separate_successive_pages() {
    let root = Uuid::from_u128(1);
    let center = [20., 40., 60.];
    let mut points = Points::from([(root, center)]);
    for start in [2, 66] {
        let ids = (start..start + 64).map(Uuid::from_u128);
        let nodes = ids
            .clone()
            .map(|key| Node {
                key,
                level: 1,
                structural: true,
                degree: 1,
                memory: false,
            })
            .collect();
        let edges = ids
            .clone()
            .map(|target| Edge {
                source: root,
                target,
                kind: "parent_of".into(),
                suggested: false,
            })
            .collect();
        let anchors = ids.clone().map(|k| (k, [0., 0.])).collect();
        let previous = points.clone();
        points = place(nodes, edges, anchors, points, HashMap::from([(root, 0)]), 0);
        for (key, point) in previous {
            assert_eq!(points[&key], point);
        }
        let mut radii = ids.map(|id| {
            let [x, y, z] = points[&id];
            assert!(z < center[2]);
            (x - center[0]).hypot(y - center[1]).hypot(z - center[2])
        });
        let radius = radii.next().unwrap();
        assert!(radii.all(|r| (r - radius).abs() < 1e-6));
    }
    let mut seen = HashSet::new();
    for [x, y, _] in points.values() {
        assert!(seen.insert((x.to_bits(), y.to_bits())));
    }
}
