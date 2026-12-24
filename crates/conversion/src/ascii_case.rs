//! Case-insensitive ASCII prefix and suffix matching that never slices inside a UTF-8 character: asset paths may hold non-ASCII characters,
//! and `value[..n].eq_ignore_ascii_case(prefix)` panics when byte `n` falls inside one. Match on bytes and slice only after a match: an ASCII
//! prefix or suffix that matched ends on a char boundary.

pub(crate) fn strip_prefix_ignore_ascii_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.as_bytes().get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix.as_bytes()) {
        value.get(prefix.len()..)
    } else {
        None
    }
}

pub(crate) fn strip_suffix_ignore_ascii_case<'a>(value: &'a str, suffix: &str) -> Option<&'a str> {
    let start = value.len().checked_sub(suffix.len())?;
    if value.as_bytes()[start..].eq_ignore_ascii_case(suffix.as_bytes()) {
        value.get(..start)
    } else {
        None
    }
}

pub(crate) fn starts_with_ignore_ascii_case(value: &str, prefix: &str) -> bool {
    strip_prefix_ignore_ascii_case(value, prefix).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_ascii_at_the_cut_is_a_mismatch_not_a_panic() {
        assert_eq!(strip_prefix_ignore_ascii_case(r"Armor\Épée.nif", r"meshes\"), None);
        assert_eq!(strip_suffix_ignore_ascii_case("€€", ".nif"), None);
        assert_eq!(strip_suffix_ignore_ascii_case(r"Armor\Épée.nif", ".nif"), Some(r"Armor\Épée"));
        assert!(!starts_with_ignore_ascii_case("Run€", "RunF"));
    }
}
