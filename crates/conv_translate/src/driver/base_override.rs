//! A user mod's edit of a record in a converted master (FNV.esm): written as an override of the converted
//! record. The translated edit carries every field the source record has; the subrecords only a later phase
//! of the base's conversion wrote (VMAD, keywords, precombines) come from the converted record.

use conv_core::plugin::{Plugin, Rec, Sig, Sub};
use rustc_hash::FxHashSet;

/// How the driver writes one listed override. Unlisted overrides of a target master are not written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BaseOverride {
    /// Write the translated edit over the converted record; `false` writes the converted record as it is (a
    /// cell or worldspace the mod repeats unchanged, as the parent of its placed refs).
    pub translate: bool,
    /// A cell whose precombined refs the mod moves or edits: without the precombine and previs data the
    /// engine draws every ref on its own instead of the stale combined meshes.
    pub strip_precombines: bool,
}

const PRECOMBINE_SIGS: [Sig; 5] = [*b"PCMB", *b"XCRI", *b"XPRI", *b"VISI", *b"RVIS"];

/// The record written for `edit` (the emitted translation, in the output's FormID space). `masters` are the
/// output's masters in order; the record is the one at `edit.form_id` in the master that index names.
pub fn write(edit: Rec, how: BaseOverride, masters: &[std::sync::Arc<Plugin>]) -> Result<Rec, String> {
    let index = (edit.form_id >> 24) as usize;
    let master = masters.get(index).ok_or_else(|| format!("{:08X} names no master", edit.form_id))?;
    // Every master before the converted one, in the same order: its records' FormIDs read the same in the output.
    let aligned = master.masters.len() == index && master.masters.iter().zip(masters).all(|(a, b)| a.eq_ignore_ascii_case(&b.name));
    if !aligned {
        return Err(format!("{}'s masters are not the output's first {index}", master.name));
    }
    let base = master
        .read(master.own_index() << 24 | edit.form_id & 0x00FF_FFFF)
        .ok_or_else(|| format!("{:06X} is not in {}", edit.form_id & 0x00FF_FFFF, master.name))?;
    let mut out = if how.translate { fill(edit, &base) } else { Rec { form_id: edit.form_id, ..base } };
    if how.strip_precombines {
        out.subs.retain(|sub| !PRECOMBINE_SIGS.contains(&sub.sig));
    }
    Ok(out)
}

/// `edit` with every subrecord of a signature it lacks taken from `base`, each placed after the edit's last
/// subrecord of the signature that came before it in `base`.
fn fill(mut edit: Rec, base: &Rec) -> Rec {
    let have: FxHashSet<Sig> = edit.subs.iter().map(|sub| sub.sig).collect();
    let mut at = 0;
    for sub in &base.subs {
        if have.contains(&sub.sig) {
            at = edit.subs.iter().rposition(|s| s.sig == sub.sig).map_or(at, |i| i + 1);
        } else {
            edit.subs.insert(at, Sub { sig: sub.sig, data: sub.data.clone() });
            at += 1;
        }
    }
    edit
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn rec(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], &[u8])]) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.to_vec() }).collect() }
    }

    fn sigs(rec: &Rec) -> Vec<String> {
        rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect()
    }

    fn masters(records: &[Rec]) -> Vec<Arc<Plugin>> {
        vec![Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap()), Arc::new(Plugin::from_records("FNV.esm", &["Fallout4.esm"], records).unwrap())]
    }

    /// An NPC the mod renames keeps the script and keywords the base's conversion gave it, in record order.
    #[test]
    fn a_translated_edit_keeps_the_converted_only_subrecords() {
        let base = rec(b"NPC_", 0x01_000900, &[(b"EDID", b"Gecko\0"), (b"VMAD", b"script"), (b"FULL", b"Gecko\0"), (b"KWDA", b"kw"), (b"RNAM", b"race")]);
        let edit = rec(b"NPC_", 0x01_000900, &[(b"EDID", b"Gecko\0"), (b"FULL", b"Big Gecko\0"), (b"RNAM", b"race")]);
        let out = write(edit, BaseOverride { translate: true, strip_precombines: false }, &masters(&[base])).unwrap();
        assert_eq!(sigs(&out), ["EDID", "VMAD", "FULL", "KWDA", "RNAM"]);
        assert_eq!(out.first(b"FULL"), Some(&b"Big Gecko\0"[..]), "the mod's value wins");
        assert_eq!(out.first(b"VMAD"), Some(&b"script"[..]));
    }

    #[test]
    fn an_unchanged_cell_is_the_converted_cell_and_edited_refs_drop_its_precombines() {
        let cell = rec(b"CELL", 0x01_000A00, &[(b"EDID", b"Strip\0"), (b"PCMB", b"1"), (b"XCRI", b"refs"), (b"XCLW", b"w"), (b"VISI", b"1")]);
        let edit = rec(b"CELL", 0x01_000A00, &[(b"EDID", b"Strip\0")]);
        let out = write(edit.clone(), BaseOverride::default(), &masters(&[cell.clone()])).unwrap();
        assert_eq!(out.subs, cell.subs);
        let out = write(edit, BaseOverride { translate: false, strip_precombines: true }, &masters(&[cell])).unwrap();
        assert_eq!(sigs(&out), ["EDID", "XCLW"]);
    }

    #[test]
    fn a_missing_or_misaligned_master_record_is_an_error() {
        let edit = rec(b"WEAP", 0x01_000B00, &[]);
        assert!(write(edit.clone(), BaseOverride::default(), &masters(&[])).unwrap_err().contains("not in FNV.esm"));
        let other = vec![Arc::new(Plugin::from_records("Other.esm", &[], &[]).unwrap()), masters(&[rec(b"WEAP", 0x01_000B00, &[])])[1].clone()];
        assert!(write(edit, BaseOverride::default(), &other).is_err());
    }
}
