//! `; B21 unconverted:` receipts in generated Papyrus, counted by class so every run shows the translation gap.

use std::collections::BTreeMap;

/// The class of one receipt (the text after `B21 unconverted:`): its category and the function, event or form kind.
pub fn receipt_class(receipt: &str) -> String {
    let receipt = receipt.trim();
    let quoted = |after: &str| receipt.split_once(after).and_then(|(_, rest)| rest.split('\'').next()).map(|name| name.split(' ').next().unwrap_or(name).to_string());
    if let Some(rest) = receipt.strip_prefix("block ") {
        return format!("block {}", rest.split([' ', ':']).next().unwrap_or(rest));
    }
    for (marker, category) in [
        ("drop: function '", "drop"),
        ("unmapped function '", "unmapped function"),
        ("function argument '", "argument"),
        ("function arity '", "arity"),
        ("actor value '", "actor value"),
        ("unmapped member '", "member"),
    ] {
        if let Some(name) = quoted(marker) {
            return if category == "member" { category.to_string() } else { format!("{category} {name}") };
        }
    }
    if receipt.contains("unmapped form reference") {
        let reason = receipt.rsplit_once(" (").map_or("", |(_, reason)| reason.trim_end_matches([')', '\'']));
        return format!("unbound form ({})", reason.split('\'').next().unwrap_or(reason).trim());
    }
    receipt.split(['\'', ':']).take(2).collect::<Vec<_>>().join(":").trim().to_string()
}

pub fn receipt_classes<'a>(sources: impl IntoIterator<Item = &'a str>) -> BTreeMap<String, usize> {
    let mut classes = BTreeMap::new();
    for line in sources.into_iter().flat_map(str::lines) {
        if let Some(receipt) = line.trim().strip_prefix("; ").and_then(|line| line.strip_prefix(fnv_script_native::lower::UNCONVERTED_COMMENT)) {
            *classes.entry(receipt_class(receipt)).or_default() += 1;
        }
    }
    classes
}

/// One warning line: the total and each class, most frequent first.
pub fn receipt_summary(classes: &BTreeMap<String, usize>) -> String {
    let mut rows = classes.iter().collect::<Vec<_>>();
    rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let total: usize = classes.values().sum();
    let rows = rows.iter().map(|(class, count)| format!("{count} {class}")).collect::<Vec<_>>().join("; ");
    format!("fnv_unconverted_receipts: {total} statements or blocks still commented out by class: {rows}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_group_by_category_and_name() {
        let psc = "Event OnLoad()\n    ; B21 unconverted: script translation drop: function 'ModDisposition' (FO4 actors have no disposition)\n    ; B21 unconverted: script translation error: unmapped form reference 'Burrow (has no exact source reference metadata)'\nEndEvent\n; B21 unconverted: block OnRelease: script translation error: unmapped event 'OnRelease'\n; B21 unconverted: script translation error: unmapped actor value 'Fatigue'\n";
        let classes = receipt_classes([psc, psc]);
        assert_eq!(classes["drop ModDisposition"], 2);
        assert_eq!(classes["unbound form (has no exact source reference metadata)"], 2);
        assert_eq!(classes["block OnRelease"], 2);
        assert_eq!(classes["actor value Fatigue"], 2);
        assert!(receipt_summary(&classes).starts_with("fnv_unconverted_receipts: 8 "), "{}", receipt_summary(&classes));
    }
}
