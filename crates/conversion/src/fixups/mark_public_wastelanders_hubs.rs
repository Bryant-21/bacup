//! Marks FO76 social hubs as public FO4 interior cells. In FO4 a faction-owned interior without CELL.DATA `Public Area` (0x0020) treats a
//! non-member player as trespassing. The source local object id is matched before mapper relocation and only that bit is set; CELL.XOWN is left intact.

use conv_translate::rec::TRec;

const CELL_OBJECT_ID_MASK: u32 = 0x00FF_FFFF;
const FO4_CELL_PUBLIC_AREA_FLAG: u16 = 0x0020;

pub(crate) const PUBLIC_SOCIAL_HUB_CELL_LOCAL_IDS: [u32; 4] = [
    0x0040_41F2, // The Wayward
    0x0040_A2C1, // Crater Core
    0x003F_880F, // Foundation Interior
    0x0003_AAB,  // Fort Atlas
];

/// Sets FO4's CELL.DATA Public Area flag for an allowlisted source cell. Returns true only when this call changes the DATA flags; ownership (XOWN) is never touched.
pub(crate) fn mark_public_social_hub(source_local: u32, target_cell: &mut TRec) -> bool {
    target_cell.sig == *b"CELL"
        && PUBLIC_SOCIAL_HUB_CELL_LOCAL_IDS.contains(&(source_local & CELL_OBJECT_ID_MASK))
        && set_cell_data_flag(target_cell, FO4_CELL_PUBLIC_AREA_FLAG)
}

/// ORs `flag` into the CELL.DATA flags (its first two bytes).
pub(crate) fn set_cell_data_flag(cell: &mut TRec, flag: u16) -> bool {
    let Some(at) = cell.position(b"DATA") else { return false };
    let data = &mut cell.subs[at].data;
    if data.len() < 2 {
        return false;
    }
    let flags = u16::from_le_bytes([data[0], data[1]]);
    let updated = flags | flag;
    data[0..2].copy_from_slice(&updated.to_le_bytes());
    updated != flags
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use conv_core::plugin::Sub;
    use conv_translate::site::FormKey;

    pub(crate) fn cell(local: u32, flags: u16, owner: u32) -> TRec {
        TRec {
            sig: *b"CELL",
            key: FormKey { plugin: 0, local },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"DATA", data: flags.to_le_bytes().to_vec() }, Sub { sig: *b"XOWN", data: owner.to_le_bytes().to_vec() }],
            sites: Vec::new(),
            warnings: Vec::new(),
        }
    }

    pub(crate) fn data_flags(record: &TRec) -> u16 {
        let data = record.first(b"DATA").expect("CELL.DATA");
        u16::from_le_bytes([data[0], data[1]])
    }

    #[test]
    fn changes_exactly_the_allowlisted_cells_and_preserves_owners() {
        let locals = [
            PUBLIC_SOCIAL_HUB_CELL_LOCAL_IDS[0],
            PUBLIC_SOCIAL_HUB_CELL_LOCAL_IDS[1],
            PUBLIC_SOCIAL_HUB_CELL_LOCAL_IDS[2],
            PUBLIC_SOCIAL_HUB_CELL_LOCAL_IDS[3],
            0x005A_7C2E, // FortAtlasDungeon01 remains private.
            0x0040_41F3,
        ];
        let mut cells: Vec<_> = locals.iter().enumerate().map(|(index, local)| cell(*local, 0x0001, 0x0001_1000 + index as u32)).collect();
        let owners_before: Vec<_> = cells.iter().map(|c| c.first(b"XOWN").unwrap().to_vec()).collect();

        let changed = cells.iter_mut().zip(locals).map(|(cell, local)| mark_public_social_hub(local, cell)).filter(|changed| *changed).count();

        assert_eq!(changed, 4);
        for cell in &cells[..4] {
            assert_eq!(data_flags(cell), 0x0001 | FO4_CELL_PUBLIC_AREA_FLAG);
        }
        assert_eq!(data_flags(&cells[4]), 0x0001);
        assert_eq!(data_flags(&cells[5]), 0x0001);
        assert_eq!(
            cells.iter().map(|c| c.first(b"XOWN").unwrap().to_vec()).collect::<Vec<_>>(),
            owners_before,
            "setting Public Area must not clear or rewrite CELL.XOWN"
        );
    }
}
