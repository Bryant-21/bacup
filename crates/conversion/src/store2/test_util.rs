//! Shared test helpers for store2 equivalence tests. The module is `#[cfg(test)]`-gated in `store2/mod.rs`.

use esp_authoring_core::plugin_runtime::{
    ParsedItem, ParsedRecord, plugin_handle_store_ref,
};

pub(crate) fn flatten_records(items: &[ParsedItem], out: &mut Vec<ParsedRecord>) {
    for item in items {
        match item {
            ParsedItem::Record(r) => out.push(r.clone()),
            ParsedItem::Group(g) => flatten_records(&g.children, out),
        }
    }
}

pub(crate) fn handle_records(handle: u64) -> Vec<ParsedRecord> {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store.get_mut(&handle).unwrap();
    let mut out = Vec::new();
    flatten_records(&slot.parsed.root_items, &mut out);
    out
}
