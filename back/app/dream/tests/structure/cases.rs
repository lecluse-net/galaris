#[test]
fn folder_links_require_a_complete_acyclic_ancestry() {
    let node = Uuid::from_u128;
    let tree = BTreeMap::from([
        (node(1), (None, node(11))),
        (node(2), (Some(node(1)), node(12))),
        (node(3), (Some(node(4)), node(13))),
        (node(4), (Some(node(3)), node(14))),
        (node(5), (Some(node(3)), node(15))),
        (node(6), (Some(node(9)), node(16))),
        (node(7), (Some(node(6)), node(17))),
        (node(8), (Some(node(2)), node(18))),
    ]);
    assert_eq!(
        folder_links(&tree),
        [(node(11), node(12), "parent_of"), (node(12), node(18), "parent_of")]
    );
}
