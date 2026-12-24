//! Points RACE skeletal models of FO76 sub-creatures at their own skeleton. Some sub-creatures reuse the
//! parent's behavior graph and `CharacterAssets` skeleton path but ship their own
//! `Actors/<Parent>/<child>/skeleton.nif`; on the parent's bones the NPC T-poses. A race qualifies when the
//! male skeletal model ends in `CharacterAssets/skeleton.nif`, a `SAPT` path is one directory deeper than
//! `Actors/<Parent>/Animations/`, and `<extracted>/meshes/Actors/<Parent>/<child>/skeleton.nif` exists (or
//! the same without `meshes/`). The female model follows only when it names the same parent skeleton: some
//! races keep a target-game fallback there (Sheepsquatch, RadHog).

use conv_core::error::ConversionError;
use std::path::{Path, PathBuf};

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext, per_record};
use conv_core::plugin::{Rec, Sig};
use conv_core::world::World;

use super::trim_nul;

pub const FACTORY: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "fix_subcreature_skeleton_paths";

const CHARACTERASSETS_MARKER: &str = "/characterassets/skeleton.nif";

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let extracted = run.source_extracted_dir.filter(|_| (!run.whole_plugin || run.nif_assets) && crate::family::targets_fo4(run));
    Ok(extracted.map(|dir| Box::new(Rules { extracted: dir.to_path_buf() }) as Box<dyn RuleSet>))
}

struct Rules {
    extracted: PathBuf,
}

impl RuleSet for Rules {
    fn needs_mapper(&self) -> bool { false }

    fn run(&self, world: &mut World<'_>) -> Report {
        let changed = per_record(world, &[*b"RACE"], |_, mut rec| rewrite(&mut rec, &self.extracted).then_some(rec));
        let mut report = Report::default();
        report.changed(NAME, changed);
        report
    }
}

fn rewrite(rec: &mut Rec, extracted: &Path) -> bool {
    let Some(male) = anam_after(rec, b"MNAM") else { return false };
    let male_file = string(&rec.subs[male].data);
    if male_file.is_empty() {
        return false;
    }
    let norm = male_file.replace('\\', "/").to_lowercase();
    let Some(head) = norm.strip_suffix(CHARACTERASSETS_MARKER) else { return false };
    let Some(("actors", parent)) = head.split_once('/') else { return false };
    if parent.is_empty() || parent.contains('/') {
        return false;
    }
    let prefix = format!("actors/{parent}/animations/");
    let Some(child) = sub_skeleton(rec, &prefix, extracted, parent) else { return false };

    let parent_cased = male_file.replace('/', "\\").split('\\').nth(1).map(str::to_string).unwrap_or_else(|| parent.to_string());
    let mut data = format!("Actors\\{parent_cased}\\{child}\\skeleton.nif").into_bytes();
    data.push(0);
    rec.subs[male].data = data.clone();
    if let Some(female) = anam_after(rec, b"FNAM")
        && string(&rec.subs[female].data).replace('\\', "/").to_lowercase() == norm
    {
        rec.subs[female].data = data;
    }
    true
}

fn anam_after(rec: &Rec, marker: &Sig) -> Option<usize> {
    let start = rec.subs.iter().position(|s| s.sig == *marker)?;
    rec.subs.iter().skip(start + 1).position(|s| s.sig == *b"ANAM").map(|i| start + 1 + i)
}

fn string(data: &[u8]) -> String {
    String::from_utf8_lossy(trim_nul(data)).into_owned()
}

fn sub_skeleton(rec: &Rec, prefix: &str, extracted: &Path, parent: &str) -> Option<String> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for sub in rec.subs.iter().filter(|s| s.sig == *b"SAPT") {
        let path = string(&sub.data).replace('\\', "/");
        let path = path.trim_matches('/');
        let lower = path.to_lowercase();
        let Some(tail) = lower.strip_prefix(prefix) else { continue };
        if tail.is_empty() || tail.contains('/') {
            continue;
        }
        let pair = (path[prefix.len()..].to_string(), tail.to_string());
        if !seen.contains(&pair) {
            seen.push(pair);
        }
    }
    seen.into_iter()
        .find(|(_, lower)| {
            !preserve_parent_skeleton(parent, lower)
                && [extracted.join("meshes"), extracted.to_path_buf()]
                    .iter()
                    .any(|root| source_vfs::is_file(&root.join("actors").join(parent).join(lower).join("skeleton.nif")))
        })
        .map(|(cased, _)| cased)
}

fn preserve_parent_skeleton(parent: &str, sub: &str) -> bool {
    sub.starts_with("ambush") || (parent == "megasloth" && sub == "ogua")
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    fn z(s: &str) -> Vec<u8> {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        v
    }

    fn race(male: &str, female: Option<&str>, subs: &[&str]) -> Rec {
        let mut list = vec![Sub { sig: *b"MNAM", data: vec![] }, Sub { sig: *b"ANAM", data: z(male) }];
        if let Some(f) = female {
            list.push(Sub { sig: *b"FNAM", data: vec![] });
            list.push(Sub { sig: *b"ANAM", data: z(f) });
        }
        list.extend(subs.iter().map(|s| Sub { sig: *b"SAPT", data: z(&format!("Actors\\Mirelurk\\Animations\\{s}")) }));
        Rec { sig: *b"RACE", form_id: 0x0100_0800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: list }
    }

    #[test]
    fn rewrites_male_and_matching_female_only_when_child_skeleton_exists() {
        let dir = tempfile::tempdir().unwrap();
        let parent_skel = "Actors\\Mirelurk\\CharacterAssets\\skeleton.nif";
        let mut rec = race(parent_skel, Some(parent_skel), &["Ambushers", "Queen"]);
        assert!(!rewrite(&mut rec.clone(), dir.path()), "no child skeleton on disk");

        for child in ["ambushers", "queen"] {
            let d = dir.path().join("meshes/actors/mirelurk").join(child);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("skeleton.nif"), b"").unwrap();
        }
        assert!(rewrite(&mut rec, dir.path()));
        assert_eq!(rec.subs[1].data, z("Actors\\Mirelurk\\Queen\\skeleton.nif"), "ambush* keeps the parent skeleton");
        assert_eq!(rec.subs[3].data, rec.subs[1].data);

        let mut fallback = race(parent_skel, Some("Actors\\Deathclaw\\CharacterAssets\\skeleton.nif"), &["Queen"]);
        assert!(rewrite(&mut fallback, dir.path()));
        assert_eq!(fallback.subs[3].data, z("Actors\\Deathclaw\\CharacterAssets\\skeleton.nif"), "target-game fallback stays");
    }
}
