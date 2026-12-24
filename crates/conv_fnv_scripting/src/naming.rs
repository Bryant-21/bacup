/// Papyrus class names are at most 38 characters; the longest generated suffix (`_EvaluatePackage`) leaves 22 for the
/// prefix. A longer mod prefix keeps its first 17 characters and a hash of the whole.
const CLASS_PREFIX_MAX: usize = 22;

/// The mod prefix as generated Papyrus class names start with it: unchanged when it fits, else shortened deterministically.
pub fn class_prefix(mod_prefix: &str) -> String {
    shortened(mod_prefix, CLASS_PREFIX_MAX)
}

/// `name` when it is at most `max` characters, else its first `max - 5` and a hash of the whole (`_XXXX`).
pub fn shortened(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let hash = name.bytes().fold(0x811C_9DC5u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    let head: String = name.chars().take(max - 5).collect();
    format!("{head}_{:04X}", hash & 0xFFFF)
}

/// Standalone (SCPT) script class name: `<prefix>_S_<source-local>`.
pub fn standalone_script_name(mod_prefix: &str, source_local: u32) -> String {
    format!("{}_S_{source_local:06X}", class_prefix(mod_prefix))
}

/// Quest fragment class name: `QF_<prefix>_<source-local>`.
pub fn quest_fragment_name(mod_prefix: &str, source_local: u32) -> String {
    format!("QF_{}_{source_local:06X}", class_prefix(mod_prefix))
}

/// Topic-info fragment class name: `TIF_<prefix>_<form_id>`. The prefix keeps the FNV and FO3 outputs' fragments,
/// which share `Data/Scripts` and overlapping source ids, apart.
pub fn topic_info_fragment_name(mod_prefix: &str, form_id: &str) -> String {
    format!("TIF_{}_{form_id}", class_prefix(mod_prefix))
}

/// Terminal fragment class name: `TERM_<prefix>_<form_id>`.
pub fn terminal_fragment_name(mod_prefix: &str, form_id: &str) -> String {
    format!("TERM_{}_{form_id}", class_prefix(mod_prefix))
}

/// Package fragment class name: `PF_<prefix>_<form_id>`.
pub fn package_fragment_name(mod_prefix: &str, form_id: &str) -> String {
    format!("PF_{}_{form_id}", class_prefix(mod_prefix))
}

/// EditorID of a record the conversion generates for one output: `<prefix>_<name>`.
pub fn generated_editor_id(mod_prefix: &str, name: &str) -> String {
    format!("{mod_prefix}_{name}")
}

/// The generated GREETING-projection DIAL of the audited FNV hostage (`<prefix>_TecMineHostageGreeting`).
pub const HOSTAGE_GREETING_TOPIC: &str = "TecMineHostageGreeting";
/// The generated KYWD the hostage's SayCustom names (`<prefix>_TecMineHostageFreedGreeting`).
pub const HOSTAGE_FREED_GREETING_KEYWORD: &str = "TecMineHostageFreedGreeting";

/// Scene action fragment class name: `SF_<editor_id>_<form_id>`.
pub fn scene_action_fragment_name(scene_editor_id: &str, form_id: &str) -> String {
    format!("SF_{scene_editor_id}_{form_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_mod_prefixes_shorten_class_names_deterministically() {
        let prefix = "Titans_of_The_New_West_FO4";
        assert_eq!(class_prefix("The_Frontier_FO4"), "The_Frontier_FO4");
        assert_eq!(class_prefix(prefix), class_prefix(prefix));
        assert_eq!(class_prefix(prefix).len(), 22);
        assert!(class_prefix(prefix).starts_with("Titans_of_The_New_"));
        assert_ne!(class_prefix(prefix), class_prefix("Titans_of_The_New_West_FO3"));
        assert!(crate::package::evaluate_package_class(prefix).len() <= 38);
        assert!(topic_info_fragment_name(prefix, "0012ABCD").len() <= 38);
    }

    #[test]
    fn topic_info_fragment() {
        assert_eq!(topic_info_fragment_name("FNV", "ABCDEF"), "TIF_FNV_ABCDEF");
        assert_ne!(topic_info_fragment_name("FNV", "ABCDEF"), topic_info_fragment_name("FO3", "ABCDEF"));
        assert_eq!(terminal_fragment_name("FO3", "064B87"), "TERM_FO3_064B87");
        assert_eq!(package_fragment_name("FO3", "04DDDA"), "PF_FO3_04DDDA");
        assert_eq!(generated_editor_id("FO3", HOSTAGE_FREED_GREETING_KEYWORD), "FO3_TecMineHostageFreedGreeting");
    }
}
