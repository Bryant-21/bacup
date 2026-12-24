use bacup_driver::model::tales_config::{
    Schema, apply_edits, carry_forward, load_schema, parse_config, read, set_value, template_text,
};

fn find(id: &str) -> Option<&'static bacup_driver::model::tales_config::Setting> {
    load_schema().settings().find(|s| s.id() == id)
}

#[test]
fn game_style_survives_install_and_carry_forward() {
    let schema = load_schema();
    let style = find("Menus/sStyle").expect("Menus/sStyle in schema");
    assert_eq!((style.kind.as_str(), style.default.as_str(), style.applies.as_str()), ("choice", "hud", "live"));
    let values: Vec<_> = style.choices.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(values, ["hud", "fo76", "fo4", "fnv", "skyrim", "starfield"]);
    for value in values {
        let text = apply_edits(template_text(), &[(style.id(), value.to_owned())], schema);
        assert_eq!(read(&parse_config(&carry_forward(Some(&text), None, schema)), style), value);
    }
}

#[test]
fn set_value_writes_hungarian_types_and_keeps_comments() {
    let text = "[A.B]\n# about flag\nbFlag = false\nfScale = 1.5\n";
    let out = set_value(text, "A.B", "bFlag", "1");
    assert_eq!(out, "[A.B]\n# about flag\nbFlag = true\nfScale = 1.5\n");
    let out = set_value(&out, "A.B", "fScale", "2");
    assert!(out.contains("fScale = 2.0\n"), "{out}");
    let out = set_value(&out, "A.B", "iCount", "7");
    assert!(out.ends_with("iCount = 7\n"), "{out}");
    let out = set_value(&out, "A.B", "sKey", "72,0");
    assert!(out.ends_with("sKey = \"72,0\"\n"), "{out}");
    assert_eq!(set_value(&out, "A.B", "iCount", "abc"), out, "a non-number leaves an int key unchanged");
    let out = set_value("", "New.Table", "fValue", "0.1");
    assert_eq!(parse_config(&out)["New"]["Table"]["fValue"].as_float(), Some(0.1));
}

#[test]
fn carry_forward_keeps_values_and_copies_tables_whole() {
    let schema = Schema { pages: Vec::new(), tables: vec!["Tiers".to_owned()] };
    let template = "# header\n[HUD]\n# crosshair help\nbCrosshair = true\nfScale = 1.0\n\n[Tiers]\nDefault = \"15,50\"\nLegendary = \"50,100\"\n";
    let deployed = "[HUD]\nbCrosshair = false\nfScale = 2\nbOld = true\n\n[Tiers]\nMine = \"1,2\"\n";
    let out = carry_forward(Some(deployed), Some(template), &schema);
    let config = parse_config(&out);
    assert!(out.contains("# crosshair help\nbCrosshair = false\n"), "{out}");
    assert_eq!(config["HUD"]["fScale"].as_float(), Some(2.0), "int in a float key is coerced");
    assert_eq!(config["HUD"]["bOld"].as_bool(), Some(true));
    let tiers = config["Tiers"].as_table().unwrap();
    assert_eq!(tiers.iter().map(|(k, _)| k).collect::<Vec<_>>(), ["Mine"]);
    assert_eq!(carry_forward(Some("not = [valid"), Some(template), &schema), template);
    assert_eq!(carry_forward(None, Some(template), &schema), template);
}
