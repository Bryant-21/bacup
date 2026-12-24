//! Let the player fast travel out of converted FO76 interior cells. FO4 reads CELL.DATA 0x0004 inverted for interiors: an interior blocks
//! fast travel unless the bit is set, and FO76 interiors arrive with it clear.

use conv_translate::rec::TRec;

use crate::fixups::mark_public_wastelanders_hubs::set_cell_data_flag;

const FO4_INTERIOR_CAN_TRAVEL_FROM_FLAG: u16 = 0x0004;

/// Returns true only when this invocation changes the DATA flags.
pub(crate) fn allow_fast_travel_from_interior(target_cell: &mut TRec) -> bool {
    set_cell_data_flag(target_cell, FO4_INTERIOR_CAN_TRAVEL_FROM_FLAG)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixups::mark_public_wastelanders_hubs::tests::{cell, data_flags};

    #[test]
    fn sets_can_travel_from_bit_and_preserves_other_flags() {
        let mut cell = cell(0x0000_0800, 0x0001 | 0x0020 | 0x0400, 0);

        assert!(allow_fast_travel_from_interior(&mut cell));
        assert_eq!(data_flags(&cell), 0x0001 | 0x0004 | 0x0020 | 0x0400);
    }

    #[test]
    fn already_travelable_interior_is_unchanged() {
        let mut cell = cell(0x0000_0800, 0x0001 | FO4_INTERIOR_CAN_TRAVEL_FROM_FLAG, 0);

        assert!(!allow_fast_travel_from_interior(&mut cell));
        assert_eq!(data_flags(&cell), 0x0005);
    }
}
