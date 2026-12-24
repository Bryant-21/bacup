//! FNV/FO3 flag bits that FO4 keeps in the same place under another meaning. The header mask and the save-time
//! enum gate drop only bits FO4 does not define, so a bit both games define keeps FO4's meaning unless it is
//! rewritten here. Oblivion (NPC_ 0x80000 is Starts Dead) has its own lowerings.

use conv_core::plugin::Sig;
use conv_translate::driver::Cand;
use conv_translate::site::SiteKind;
use conv_translate::world::{Outcome, World};

use super::fields::edit;
use super::lane_a::eid;

/// Base records whose header bit 10 is FNV/FO3's Quest Item. FO4 has no base quest-item flag and reads the
/// bit as Headtrack Marker (ACTI, STAT), Loadscreen (SCOL) or an undefined bit (NPC_, ARMO).
const QUEST_ITEM_SIGS: [&Sig; 19] = [
    b"ACTI", b"ALCH", b"ARMO", b"BOOK", b"CONT", b"CREA", b"DOOR", b"FURN", b"IDLM", b"KEYM", b"LIGH", b"MISC", b"MSTT",
    b"NPC_", b"SCOL", b"STAT", b"TACT", b"TERM", b"WEAP",
];
const QUEST_ITEM: u32 = 0x400;
/// FNV/FO3 base bit 9 is On Local Map; FO4's bit 9 is Hidden From Local Map.
const ON_LOCAL_MAP: u32 = 0x200;
/// NPC_/CREA "Unknown 19", the GECK's corpse mark (see `lane_c::carry_base_starts_dead`, which reads the source).
const UNKNOWN_19: u32 = 0x8_0000;
/// CREA "Unknown 29"; FO4 NPC_ bit 29 is Bleedout Override.
const CREA_UNKNOWN_29: u32 = 0x2000_0000;
/// ARMO `BMDT` general flag Non-Playable (byte 4); FO4 keeps it in the ARMO header.
const BMDT_NON_PLAYABLE: u8 = 0x40;
const ARMO_NON_PLAYABLE: u32 = 0x4;

pub fn base_header_flags(sig: &Sig, flags: u32) -> u32 {
    let mut out = flags;
    if QUEST_ITEM_SIGS.contains(&sig) {
        out &= !QUEST_ITEM;
    }
    if matches!(sig, b"ACTI" | b"STAT" | b"SCOL" | b"MSTT" | b"TACT") {
        out &= !ON_LOCAL_MAP;
    }
    if matches!(sig, b"NPC_" | b"CREA") {
        out &= !UNKNOWN_19;
    }
    if sig == b"CREA" {
        out &= !CREA_UNKNOWN_29;
    }
    out
}

const REF_HIDDEN_FROM_LOCAL_MAP: u32 = 0x40;
const REF_TURN_OFF_FIRE: u32 = 0x80;
const REF_INACCESSIBLE: u32 = 0x100;
const REF_CASTS_SHADOWS: u32 = 0x200;
const REF_REFRACTED_BY_AUTO_WATER: u32 = 0x2000_0000;
const REF_NAVMESH_GROUND: u32 = 0x4000_0000;
/// FNV/FO3 High Priority LOD. FO4 reads bit 16 as Is Full LOD: the reference joins the worldspace's persistent sky
/// cell and draws its full model everywhere.
const REF_HIGH_PRIORITY_LOD: u32 = 0x1_0000;
const FO4_REF_HIDDEN_FROM_LOCAL_MAP: u32 = 0x200;

/// FO4's reference bits depend on the base type (`wbREFRRecordFlagsDecider`): bits 6/8/9 are Hidden From Local Map /
/// Inaccessible / Casts Shadows (Motion Blur) only on the bases that mean that in FO4, Refracted By Auto Water (29) is
/// FO4's Don't Havok Settle, Navmesh Ground (30) is FO4's No Respawn except on containers and terminals, and High
/// Priority LOD (16) would be FO4's Is Full LOD.
pub fn refr_header_flags(base: Option<&Sig>, flags: u32) -> u32 {
    let mut out = flags
        & !(REF_HIDDEN_FROM_LOCAL_MAP | REF_TURN_OFF_FIRE | REF_INACCESSIBLE | REF_CASTS_SHADOWS | REF_REFRACTED_BY_AUTO_WATER | REF_NAVMESH_GROUND | REF_HIGH_PRIORITY_LOD);
    match base {
        Some(b"DOOR") => out |= flags & (REF_HIDDEN_FROM_LOCAL_MAP | REF_INACCESSIBLE),
        Some(b"ACTI" | b"STAT" | b"SCOL" | b"TREE") if flags & REF_HIDDEN_FROM_LOCAL_MAP != 0 => out |= FO4_REF_HIDDEN_FROM_LOCAL_MAP,
        Some(b"LIGH" | b"MSTT") => out |= flags & REF_CASTS_SHADOWS,
        Some(b"CONT" | b"TERM") => out |= flags & REF_NAVMESH_GROUND,
        _ => {}
    }
    out
}

/// FNV/FO3 map marker type (`TNAM` byte 0) → FO4's: None, City, Settlement, Encampment, Natural Landmark, Cave,
/// Factory, Monument, Military, Office, Town Ruins, Urban Ruins, Sewer Ruins, Metro, Vault. FO4 has no None; it
/// stays 0 (no vanilla FNV/FO3 marker uses it).
pub fn map_marker_type(source: u8) -> u8 {
    const FO4: [u8; 15] = [0, 1, 13, 3, 8, 0, 4, 5, 7, 9, 10, 11, 14, 6, 15];
    FO4.get(usize::from(source)).copied().unwrap_or(source)
}

/// MESG `DNAM` bit 1 is FNV/FO3 Auto Display and FO4 Delay Initial Display.
const MESG_AUTO_DISPLAY: u8 = 0x2;
const MESG_MESSAGE_BOX: u8 = 0x1;
/// The OK-only boxes each DLC's startup quest shows on load, and the pre-order packs' "items added" boxes
/// (`VPreorder*SCRIPT`). Without the box flag FO4's `Message.Show()` puts them in the HUD corner instead of pausing
/// the game. Other OK-only boxes stay boxes.
const DLC_START_MESSAGES: [&str; 21] = [
    "NVDLC01DownloadMessage",
    "NVDLC01LoadedMsg",
    "NVDLC02LoadMessage01",
    "NVDLC02LoadMessage02",
    "NVDLC03LoadMessage01",
    "NVDLC03LoadMessage02",
    "NVDLC04LoadMessage01",
    "NVDLC04LoadMessage02",
    "NVDLC04ReloadMessage",
    "NVDLC05LoadMessage01",
    "NVDLC05LoadMessage02",
    "DLC01DownloadMessage",
    "DLC02StartMessage",
    "DLC03StartMessage",
    "DLC04StartMessage",
    "DLC05StartMessage",
    "PreorderMessageInventoryCaravan",
    "PreorderMessageInventoryClassic",
    "PreorderMessageInventoryMercenary",
    "PreorderMessageInventoryTribal",
    "PreorderMessageSuite",
];
/// WATR `FNAM` bit 1 is FNV/FO3 Reflective and undefined in FO4; bit 0 (Causes Damage / Dangerous) is shared.
const WATR_REFLECTIVE: u8 = 0x2;

pub fn lower_legacy_flags(world: &World, c: &mut Cand) -> Outcome {
    let sig = c.rec.sig;
    c.rec.flags = match &sig {
        b"REFR" => refr_header_flags(refr_base(world, c).as_ref(), c.rec.flags),
        b"ACHR" | b"ACRE" | b"PGRE" | b"PMIS" | b"PBEA" | b"PFLA" | b"CELL" | b"LSCR" => c.rec.flags,
        _ => base_header_flags(&sig, c.rec.flags),
    };
    if sig == *b"ARMO" && c.rec.first(b"BMDT").and_then(|d| d.get(4)).is_some_and(|f| f & BMDT_NON_PLAYABLE != 0) {
        c.rec.flags |= ARMO_NON_PLAYABLE;
    }
    match &sig {
        b"REFR" => edit(c, |entries| {
            let mut marker = false;
            for e in entries.iter_mut() {
                match &e.sig {
                    b"XMRK" => marker = true,
                    b"TNAM" if marker => {
                        if let Some(kind) = e.data.first_mut() {
                            *kind = map_marker_type(*kind);
                        }
                        marker = false;
                    }
                    _ => {}
                }
            }
        }),
        b"MESG" => {
            let dlc_start = eid(c).is_some_and(|e| DLC_START_MESSAGES.iter().any(|d| d.eq_ignore_ascii_case(&e)));
            clear_first_byte_bits(c, b"DNAM", MESG_AUTO_DISPLAY | if dlc_start { MESG_MESSAGE_BOX } else { 0 })
        }
        b"WATR" => clear_first_byte_bits(c, b"FNAM", WATR_REFLECTIVE),
        _ => {}
    }
    Outcome::KEEP
}

fn clear_first_byte_bits(c: &mut Cand, sub: &Sig, bits: u8) {
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(sub)) {
            if let Some(b) = e.data.first_mut() {
                *b &= !bits;
            }
        }
    });
}

fn refr_base(world: &World, c: &Cand) -> Option<Sig> {
    let at = c.rec.position(b"NAME")?;
    let key = c.rec.sites_in(at).find_map(|s| match s.kind {
        SiteKind::FormRef(k) if s.off == 0 => Some(k),
        _ => None,
    })?;
    world.sig_of(key)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::default::Decoder;
    use conv_translate::world::RunConfig;

    use super::*;

    fn rec(sig: &[u8; 4], id: u32, flags: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
        Rec { sig: *sig, form_id: id, flags, version_control: 0, form_version: 15, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect() }
    }

    fn lowered(records: &[Rec], raw: u32) -> Cand {
        let source = Plugin::from_records("Legacy.esm", &[], records).unwrap();
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[]).unwrap();
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Legacy.esm".into(), target_localized: true };
        let world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
        let d = Decoder::new(&world).decode(&world, &world.source.read(raw).unwrap());
        let mut c = Cand::new(d.trec.key, d.trec, d.kinds);
        assert_eq!(lower_legacy_flags(&world, &mut c), Outcome::KEEP);
        c
    }

    #[test]
    fn base_quest_item_on_local_map_and_corpse_marks_have_no_fo4_meaning() {
        // FalloutNV.esm VURm87AirlockLow: On Local Map. FO4 would hide it from the local map.
        assert_eq!(base_header_flags(b"STAT", 0x0200_0200), 0x0200_0000);
        assert_eq!(base_header_flags(b"ACTI", 0x0001_0400), 0x0001_0000);
        assert_eq!(base_header_flags(b"SCOL", 0x400), 0);
        assert_eq!(base_header_flags(b"NPC_", 0x8_0400), 0);
        assert_eq!(base_header_flags(b"CREA", 0x2008_0400), 0);
        assert_eq!(base_header_flags(b"ALCH", 0x2000_0000), 0x2000_0000);
        assert_eq!(base_header_flags(b"FURN", 0x2001_0000), 0x2001_0000);
        assert_eq!(base_header_flags(b"CELL", 0x400), 0x400);
    }

    #[test]
    fn reference_bits_follow_the_fo4_base_type() {
        let all = 0x40 | 0x80 | 0x100 | 0x200 | 0x2000_0000 | 0x4000_0000;
        assert_eq!(refr_header_flags(Some(b"DOOR"), all | 0x400), 0x40 | 0x100 | 0x400);
        assert_eq!(refr_header_flags(Some(b"STAT"), all | 0x8000), 0x200 | 0x8000);
        assert_eq!(refr_header_flags(Some(b"STAT"), 0x200 | 0x10000), 0, "High Priority LOD is not FO4's Is Full LOD");
        assert_eq!(refr_header_flags(Some(b"LIGH"), all), 0x200);
        assert_eq!(refr_header_flags(Some(b"CONT"), all | 0x0200_0000), 0x4000_0000 | 0x0200_0000);
        assert_eq!(refr_header_flags(Some(b"MISC"), all | 0x800), 0x800);
        assert_eq!(refr_header_flags(None, all | 0x8000_0000), 0x8000_0000);
        {
            use super::super::lane_a::fo4_light_flags;
            assert_eq!(fo4_light_flags(0x200 | 0x8), 0x4000 | 0x8);
            // Fallout3.esm VaultBrightWhite200: Spot Light + Spot Shadow is FO4's shadow spotlight alone.
            assert_eq!(fo4_light_flags(0x600), 0x400);
            assert_eq!(fo4_light_flags(0x4 | 0x2 | 0x20), 0x2 | 0x20);
        }
    }

    #[test]
    fn records_take_fo4_flags() {
        let stat = rec(b"STAT", 0x800, 0x200, &[(b"EDID", b"Wall\0".to_vec())]);
        let marker = rec(b"REFR", 0x801, 0x40 | 0x2000_0400, &[
            (b"NAME", 0x800u32.to_le_bytes().to_vec()),
            (b"XMRK", vec![]),
            (b"FNAM", vec![3]),
            (b"TNAM", vec![5, 0]),
        ]);
        let armo = rec(b"ARMO", 0x802, 0x400, &[(b"EDID", b"Badge\0".to_vec()), (b"BMDT", vec![0, 0, 2, 0, 0x40, 0, 0, 0])]);
        let mesg = rec(b"MESG", 0x803, 0, &[(b"EDID", b"HelpMsg\0".to_vec()), (b"DNAM", 3u32.to_le_bytes().to_vec())]);
        let watr = rec(b"WATR", 0x804, 0, &[(b"EDID", b"Lake ".to_vec()), (b"FNAM", vec![3])]);
        let all = [stat, marker, armo, mesg, watr];
        assert_eq!(lowered(&all, 0x800).rec.flags, 0);
        let refr = lowered(&all, 0x801);
        assert_eq!(refr.rec.flags, 0x200 | 0x400, "hidden moves to FO4's static bit, refracted goes");
        assert_eq!(refr.rec.first(b"TNAM").unwrap(), [0, 0], "Cave is FO4 type 0");
        assert_eq!(lowered(&all, 0x802).rec.flags, ARMO_NON_PLAYABLE);
        assert_eq!(lowered(&all, 0x803).rec.first(b"DNAM").unwrap()[0], 1);
        assert_eq!(lowered(&all, 0x804).rec.first(b"FNAM").unwrap()[0], 1, "Reflective goes, Causes Damage stays");
        {
            let mesg = |id, edid: &str| rec(b"MESG", id, 0, &[(b"EDID", format!("{edid}\0").into_bytes()), (b"DNAM", 1u32.to_le_bytes().to_vec())]);
            let all = [
                mesg(0x800, "NVDLC02LoadMessage01"),
                mesg(0x801, "DLC04StartMessage"),
                mesg(0x802, "NVDLC01ElevatorLockedMsg"),
                mesg(0x803, "PreorderMessageInventoryClassic"),
            ];
            assert_eq!(lowered(&all, 0x800).rec.first(b"DNAM").unwrap()[0], 0);
            assert_eq!(lowered(&all, 0x801).rec.first(b"DNAM").unwrap()[0], 0);
            assert_eq!(lowered(&all, 0x803).rec.first(b"DNAM").unwrap()[0], 0, "pre-order pack box");
            assert_eq!(lowered(&all, 0x802).rec.first(b"DNAM").unwrap()[0], 1, "other OK-only boxes stay boxes");
        }
    }
}
