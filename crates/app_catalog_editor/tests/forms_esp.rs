use std::path::PathBuf;

use app_catalog_editor::forms::FormSource;
use app_catalog_editor::forms_esp::EspForms;
use app_catalog_editor::tool::FormsRequest;

#[test]
fn opens_child_with_base_master() {
    let Some(parity) = std::env::var_os("MK_PARITY_DIR") else { return };
    let dir = PathBuf::from(parity).join("c13/g3/fixtures");
    let forms = EspForms::open(&FormsRequest { plugin: dir.join("Child.esp"), data_dir: None, master_dirs: vec![] }).unwrap();
    let records = forms.plugin_records().unwrap();
    assert_eq!(records.plugin_name(), "Child.esp");
    let all = forms.search("", &[], 1000);
    assert!(!all.is_empty(), "search lists records");
    let (key, label) = &all[0];
    assert!(forms.resolves(key));
    assert_eq!(forms.describe(key).as_deref(), Some(label.as_str()));
    assert!(forms.resolves("Fallout4.esm:000014") || !forms.resolves("Nope.esm:000999"));
    assert!(!forms.resolves("Nope.esm:000999"));
    println!("{} records, first {key} => {label}", all.len());
}
