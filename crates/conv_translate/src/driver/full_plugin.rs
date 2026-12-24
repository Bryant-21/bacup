//! Whole-plugin bookkeeping captured in pass E: records translated per signature, and who still references an
//! unresolved source record or a target-master record.

use conv_core::plugin::Sig;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::default::Kind;
use crate::rec::TRec;
use crate::site::{FormKey, SiteKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RefOwner {
    pub owner: FormKey,
    pub owner_sig: Sig,
}

#[derive(Clone, Debug, Default)]
pub struct FullPluginState {
    pub translated_by_signature: FxHashMap<Sig, u32>,
    pub unresolved_source_ref_owners: FxHashMap<FormKey, Vec<RefOwner>>,
    pub target_master_ref_owners: FxHashMap<FormKey, Vec<RefOwner>>,
    seen_unresolved: FxHashSet<(FormKey, FormKey)>,
    seen_target_master: FxHashSet<(FormKey, FormKey)>,
}

impl FullPluginState {
    /// One written record: its unresolved source refs (pass A's walk), its FormRefs into a target
    /// master, and the raw master-0 refs of untyped `XLCN`/`XEZN`/`XAPR` (owned by `first_master`).
    pub fn capture(&mut self, rec: &TRec, kinds: &[Kind], unresolved: &FxHashSet<FormKey>, target_masters: &[u16], first_master: Option<u16>) {
        *self.translated_by_signature.entry(rec.sig).or_insert(0) += 1;
        let owner = RefOwner { owner: rec.key, owner_sig: rec.sig };
        // `unresolved` is pass A's walk; a later rebuild (`post`, class A, the kernel) can drop the field.
        let present: FxHashSet<FormKey> = rec.sites.iter().filter_map(|s| match s.kind { SiteKind::FormRef(k) => Some(k), _ => None }).collect();
        // The owner lists are compared as sets at the gate, so iteration order does not matter.
        for r in unresolved.iter().filter(|r| r.local != 0 && present.contains(r)) {
            if self.seen_unresolved.insert((owner.owner, *r)) {
                self.unresolved_source_ref_owners.entry(*r).or_default().push(owner);
            }
        }
        for site in &rec.sites {
            if let SiteKind::FormRef(key) = site.kind
                && key.local != 0
                && target_masters.contains(&key.plugin)
            {
                self.target_master(key, owner);
            }
        }
        let Some(first) = first_master else { return };
        for (k, sub) in rec.subs.iter().enumerate() {
            if !matches!(&sub.sig, b"XLCN" | b"XEZN" | b"XAPR") || !kinds[k].is_bytes() || rec.sites_in(k).next().is_some() {
                continue;
            }
            let Some(raw) = sub.data.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())) else { continue };
            if raw != 0 && raw >> 24 == 0 {
                self.target_master(FormKey { plugin: first, local: raw }, owner);
            }
        }
    }

    fn target_master(&mut self, key: FormKey, owner: RefOwner) {
        if self.seen_target_master.insert((owner.owner, key)) {
            self.target_master_ref_owners.entry(key).or_default().push(owner);
        }
    }

    /// The run warning pushed after the tail.
    pub fn summary(&self) -> String {
        format!("full_plugin_state:unresolved_refs={};target_master_refs={}", self.unresolved_source_ref_owners.len(), self.target_master_ref_owners.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::Site;
    use conv_core::plugin::Sub;

    /// A ref the walk left unresolved counts only while the written record still holds it: a rebuild
    /// that dropped the field (a template `post`, the kernel) leaves nothing dangling.
    #[test]
    fn unresolved_refs_count_only_fields_still_written() {
        let (kept, dropped) = (FormKey { plugin: 0, local: 0x900 }, FormKey { plugin: 0, local: 0x901 });
        let rec = TRec {
            sig: *b"DOOR", key: FormKey { plugin: 1, local: 0x800 }, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: vec![Sub { sig: *b"SNAM", data: vec![0; 4] }],
            sites: vec![Site { sub: 0, off: 0, kind: SiteKind::FormRef(kept) }],
            warnings: Vec::new(),
        };
        let mut state = FullPluginState::default();
        state.capture(&rec, &[Kind::FormId], &[kept, dropped].into_iter().collect(), &[], None);
        assert_eq!(state.unresolved_source_ref_owners.keys().copied().collect::<Vec<_>>(), [kept]);
    }
}
