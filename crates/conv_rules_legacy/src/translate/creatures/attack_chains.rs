use super::motion::TextKeyEvidence;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceNextAttack {
    pub group: u8,
    pub time: f64,
}

pub fn source_default_attack_group(configured_group: u8) -> u8 {
    if configured_group == 255 {
        32
    } else {
        configured_group
    }
}

pub fn first_source_next_attack(
    text_keys: &[TextKeyEvidence],
    configured_group: u8,
) -> Option<SourceNextAttack> {
    // AnimData::GetNextWeaponSequenceKey (FNV 0x495E40) returns the first
    // prefix match in source array order, even when its suffix is unrecognized.
    text_keys.iter().find_map(|key| {
        let text = key.text.as_bytes();
        if !text.get(..2)?.eq_ignore_ascii_case(b"a:") {
            return None;
        }
        let group = match text.get(2).map(u8::to_ascii_lowercase) {
            Some(b'l') => 26,
            Some(b'3') => 38,
            Some(b'4') => 44,
            Some(b'5') => 50,
            Some(b'6') => 56,
            Some(b'7') => 62,
            Some(b'8') => 68,
            _ => source_default_attack_group(configured_group),
        };
        Some(SourceNextAttack {
            group,
            time: key.time,
        })
    })
}

pub fn next_source_movement_attack(
    text_keys: &[TextKeyEvidence],
    current_time: f64,
    configured_group: u8,
) -> u8 {
    if configured_group != 255 {
        return configured_group;
    }
    // FNV 0x495F50 returns the first matching movement key at or after the
    // current sequence time; the opening selector only recognizes its l suffix.
    let next_key = text_keys.iter().find(|key| {
        key.time >= current_time
            && key
                .text
                .as_bytes()
                .get(..2)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"m:"))
    });
    if next_key.is_some_and(|key| {
        key.text
            .as_bytes()
            .get(2)
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(&b'l'))
    }) {
        26
    } else {
        32
    }
}
