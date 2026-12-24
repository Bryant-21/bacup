//! Clear the FO76-only/CK-generated `Hand Changed` CELL DATA bit from interiors.

const FLAG_INTERIOR: u16 = 0x0001;
const FLAG_HAND_CHANGED: u16 = 0x0040;

pub(crate) fn clear_flag(data: &mut [u8]) -> bool {
    let Some(flags) = data.get(..2).map(|b| u16::from_le_bytes([b[0], b[1]])) else { return false };
    if flags & FLAG_INTERIOR == 0 || flags & FLAG_HAND_CHANGED == 0 {
        return false;
    }
    data[0..2].copy_from_slice(&(flags & !FLAG_HAND_CHANGED).to_le_bytes());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clears_only_hand_changed_interiors() {
        let mut both = (FLAG_INTERIOR | FLAG_HAND_CHANGED).to_le_bytes();
        assert!(clear_flag(&mut both));
        assert_eq!(u16::from_le_bytes(both), FLAG_INTERIOR);
        let mut exterior = FLAG_HAND_CHANGED.to_le_bytes();
        assert!(!clear_flag(&mut exterior));
        assert!(!clear_flag(&mut [1]));
    }
}
