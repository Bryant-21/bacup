#[test]
fn symbolic_graph_ids_are_numbered_without_rewriting_names_or_payloads() {
    let source = r##"<hkpackfile toplevelobject="#root"><hksection>
        <hkobject name="#0042" class="hkbStringEventPayload"><hkparam name="data">#tree_1</hkparam></hkobject>
        <hkobject name="#root"><hkparam name="children">#tree_1 #tree_10 #0042</hkparam></hkobject>
        <hkobject name="#tree_1"><hkparam name="name">#tree_1</hkparam></hkobject>
        <hkobject name="#tree_10"><hkparam name="names"><hkcstring>#tree_10</hkcstring></hkparam></hkobject>
        </hksection></hkpackfile>"##;
    let output = super::super::xml::number_generated_object_ids(source).unwrap();
    let document = roxmltree::Document::parse(&output).unwrap();
    let objects = document
        .descendants()
        .filter(|node| node.has_tag_name("hkobject"))
        .map(|node| node.attribute("name").unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(objects.len(), 4);
    assert!(objects.contains("#0042"));
    assert!(objects.iter().all(|id| id[1..].parse::<u64>().is_ok()));
    assert!(objects.contains(document.root_element().attribute("toplevelobject").unwrap()));
    let children = document
        .descendants()
        .find(|node| node.attribute("name") == Some("children"))
        .unwrap();
    assert!(
        children
            .text()
            .unwrap()
            .split_whitespace()
            .all(|id| objects.contains(id))
    );
    assert!(output.contains("<hkparam name=\"data\">#tree_1</hkparam>"));
    assert!(output.contains("<hkparam name=\"name\">#tree_1</hkparam>"));
    assert!(output.contains("<hkcstring>#tree_10</hkcstring>"));
    assert_eq!(
        super::super::xml::number_generated_object_ids(&output).unwrap(),
        output
    );
}
