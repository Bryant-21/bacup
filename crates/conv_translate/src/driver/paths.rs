//! Path namespacing (pass F, after normalise): asset paths that point at a relocated asset (one whose path
//! collides with a target base-game asset, the run's relocation member set) move into the run's namespace
//! folder. Covers model paths, legacy texture sets, decal materials and imagespace LUTs.

use rustc_hash::FxHashSet;

use crate::default::{zstring, Kind};
use crate::rec::TRec;

#[derive(Clone, Debug, Default)]
pub struct Relocation {
    pub members: FxHashSet<String>,
    pub namespace: String,
    pub legacy_texture_sets: bool,
}

impl Relocation {
    fn active(&self) -> bool {
        !self.members.is_empty() && !self.namespace.trim().is_empty()
    }

    pub fn apply(&self, rec: &mut TRec, kinds: &[Kind]) {
        if !self.active() {
            return;
        }
        let ns = self.namespace.as_str();
        for k in 0..rec.subs.len() {
            if matches!(&rec.subs[k].sig, b"MODL" | b"MOD2" | b"MOD3" | b"MOD4" | b"MOD5") {
                self.rewrite(rec, kinds, k, |p| is_relocated_mesh(p, &self.members).then(|| namespaced_mesh(p, ns)).flatten().filter(|n| n != p));
            }
        }
        if self.legacy_texture_sets && rec.sig == *b"TXST" {
            self.texture_set(rec, kinds);
        }
        if rec.sig == *b"TXST" {
            for k in 0..rec.subs.len() {
                if rec.subs[k].sig == *b"MNAM" {
                    self.rewrite(rec, kinds, k, |p| self.members.contains(&material_key(p)).then(|| namespaced_material(p, ns)).flatten());
                }
            }
        }
        let ns = ns.trim().trim_matches(|c| c == '/' || c == '\\');
        if matches!(&rec.sig, b"WTHR" | b"CLMT" | b"EFSH" | b"WATR" | b"WRLD" | b"CELL") && !ns.is_empty() {
            // Water and distant-terrain names spell out `Data\Textures\`, as FO4's own records do.
            let root = if matches!(&rec.sig, b"WATR" | b"WRLD" | b"CELL") { "Data\\Textures\\" } else { "" };
            for k in 0..rec.subs.len() {
                if is_texture_sub(&rec.sig, &rec.subs[k].sig) {
                    self.rewrite(rec, kinds, k, |p| self.members.contains(&texture_member(p)).then(|| format!("{root}{}", namespaced_texture(p, ns))));
                }
            }
        }
        if rec.sig == *b"IMGS" && !ns.is_empty() {
            for k in 0..rec.subs.len() {
                if rec.subs[k].sig == *b"TX00" && kinds[k] == Kind::Str {
                    let current = zstring(&rec.subs[k].data);
                    if self.members.contains(&texture_member(&current)) {
                        rec.replace_data(k, nul_terminated(&namespaced_texture(&current, ns), true));
                    }
                }
            }
        }
    }

    fn rewrite(&self, rec: &mut TRec, kinds: &[Kind], k: usize, map: impl Fn(&str) -> Option<String>) {
        let data = &rec.subs[k].data;
        let (current, nul) = match kinds[k] {
            Kind::Str => (zstring(data), true),
            Kind::Bytes | Kind::Relaid => (String::from_utf8_lossy(data).trim_end_matches('\0').to_string(), data.last() == Some(&0)),
            _ => return,
        };
        if let Some(new) = map(&current) {
            rec.replace_data(k, nul_terminated(&new, nul));
        }
    }

    /// Legacy `TX00`…`TX07`: relocated textures (and the `_s` LegacySpecGloss writes beside a relocated
    /// normal map) move under the namespace, lowercase as the member keys are.
    fn texture_set(&self, rec: &mut TRec, kinds: &[Kind]) {
        let key = |rec: &TRec, k: usize| -> Option<String> {
            let data = &rec.subs[k].data;
            let text = match kinds[k] {
                Kind::Str => zstring(data),
                Kind::Bytes | Kind::Relaid => std::str::from_utf8(data).ok()?.to_string(),
                _ => return None,
            };
            Some(texture_member(&text))
        };
        let spec = (0..rec.subs.len()).find(|&k| rec.subs[k].sig == *b"TX01").and_then(|k| {
            let key = key(rec, k)?;
            self.members.contains(&key).then_some(())?;
            Some(format!("{}_s.dds", key.strip_suffix("_n.dds")?))
        });
        for k in 0..rec.subs.len() {
            let sig = rec.subs[k].sig;
            if !(sig.starts_with(b"TX0") && (b'0'..=b'7').contains(&sig[3])) {
                continue;
            }
            let Some(key) = key(rec, k) else { continue };
            if !self.members.contains(&key) && !(sig == *b"TX07" && spec.as_ref() == Some(&key)) {
                continue;
            }
            let path = insert_namespace_after_root(&key, &self.namespace);
            let path = path.strip_prefix("textures/").unwrap_or(&path).to_string();
            let nul = kinds[k] == Kind::Str || rec.subs[k].data.last() == Some(&0);
            rec.replace_data(k, nul_terminated(&path, nul));
        }
    }
}

fn is_texture_sub(record: &[u8; 4], sub: &[u8; 4]) -> bool {
    match record {
        b"WTHR" => crate::maps::layouts::cloud_layer(sub).is_some(),
        b"CLMT" => matches!(sub, b"FNAM" | b"GNAM"),
        b"EFSH" => matches!(sub, b"ICON" | b"ICO2" | b"NAM7" | b"NAM8" | b"NAM9"),
        b"WATR" => matches!(sub, b"NAM2" | b"NAM3" | b"NAM4"),
        b"WRLD" => matches!(sub, b"TNAM" | b"UNAM"),
        b"CELL" => sub == b"XWEM",
        _ => false,
    }
}

fn namespaced_texture(path: &str, ns: &str) -> String {
    let relative = strip_prefix(strip_prefix(path.trim_matches('\0').replace('/', "\\"), "data\\"), "textures\\");
    format!("{ns}\\{relative}")
}

fn nul_terminated(text: &str, nul: bool) -> Vec<u8> {
    let mut out = text.as_bytes().to_vec();
    if nul {
        out.push(0);
    }
    out
}

pub fn normalize_rel(path: &str) -> String {
    let p = path.trim().trim_matches('\0').replace('\\', "/");
    let p = p.trim_start_matches('/').to_ascii_lowercase();
    if let Some((_, rest)) = p.split_once("/data/") { rest.to_string() } else { p.strip_prefix("data/").map(str::to_string).unwrap_or(p) }
}

pub(crate) fn rooted(path: &str, root: &str) -> String {
    let rel = normalize_rel(path);
    if rel.is_empty() || rel.starts_with(root) { rel } else { format!("{root}{rel}") }
}

pub fn texture_member(path: &str) -> String {
    rooted(path, "textures/")
}

fn material_key(path: &str) -> String {
    rooted(path, "materials/")
}

fn is_relocated_mesh(path: &str, members: &FxHashSet<String>) -> bool {
    let key = rooted(path, "meshes/");
    members.contains(&key)
        || key.strip_prefix("meshes/firstperson/").is_some_and(|original| members.contains(&format!("meshes/{original}")))
        // A legacy ARMA's first-person model is cut from its 3rd-person one and written beside it.
        || key.strip_suffix("_1stperson.nif").is_some_and(|stem| members.contains(&format!("{stem}.nif")))
        || key.strip_suffix("_ground.nif").is_some_and(|stem| members.contains(&format!("{stem}.nif")))
}

fn namespaced_mesh(path: &str, namespace: &str) -> Option<String> {
    let namespace = namespace.trim().trim_matches(|c| c == '/' || c == '\\');
    if namespace.is_empty() {
        return None;
    }
    let rel = path.trim().trim_matches('\0').replace('\\', "/");
    let rel = rel.trim_start_matches('/').to_owned();
    if rel.is_empty() || rel.contains(':') {
        return None;
    }
    let rel = strip_prefix(strip_prefix(rel, "data/"), "meshes/");
    let (lower, ns_lower) = (rel.to_ascii_lowercase(), namespace.to_ascii_lowercase());
    let out = if lower == ns_lower || lower.starts_with(&format!("{ns_lower}/")) { rel } else { format!("{namespace}/{rel}") };
    Some(out.replace('/', "\\"))
}

fn namespaced_material(path: &str, namespace: &str) -> Option<String> {
    let namespace = namespace.trim().trim_matches(|c| c == '/' || c == '\\');
    if namespace.is_empty() {
        return None;
    }
    let normalized = path.trim().trim_matches('\0').replace('\\', "/");
    if normalized.is_empty() || normalized.contains(':') {
        return None;
    }
    let mut parts: Vec<&str> = normalized.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.is_empty() || parts.contains(&"..") {
        return None;
    }
    let at = usize::from(parts.first().is_some_and(|p| p.eq_ignore_ascii_case("materials")));
    if parts.get(at).is_some_and(|p| p.eq_ignore_ascii_case(namespace)) {
        return None;
    }
    parts.insert(at, namespace);
    Some(parts.join("\\"))
}

fn insert_namespace_after_root(rel: &str, namespace: &str) -> String {
    let p = rel.replace('\\', "/");
    let p = p.trim_start_matches('/');
    match p.split_once('/') {
        Some((root, rest)) => format!("{root}/{namespace}/{rest}"),
        None => format!("{namespace}/{p}"),
    }
}

fn strip_prefix(value: String, prefix: &str) -> String {
    if value.len() >= prefix.len() && value.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()) { value[prefix.len()..].to_owned() } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::FormKey;
    use conv_core::plugin::Sub;

    fn rec(sig: &[u8; 4], subs: &[(&[u8; 4], &[u8])]) -> TRec {
        TRec {
            sig: *sig,
            key: FormKey { plugin: 0, local: 1 },
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.to_vec() }).collect(),
            sites: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn namespaces_relocated_models_materials_and_luts() {
        let reloc = Relocation {
            members: ["meshes/setdressing/box.nif", "materials/decals/blood.bgsm", "textures/lut/a.dds"].map(String::from).into_iter().collect(),
            namespace: "FO76".into(),
            legacy_texture_sets: false,
        };
        let mut r = rec(b"STAT", &[(b"MODL", b"SetDressing\\Box.nif\0"), (b"MOD2", b"FirstPerson\\SetDressing\\Box.nif\0"), (b"MOD3", b"Other.nif\0")]);
        reloc.apply(&mut r, &[Kind::Str; 3]);
        assert_eq!(r.subs[0].data, b"FO76\\SetDressing\\Box.nif\0");
        assert_eq!(r.subs[1].data, b"FO76\\FirstPerson\\SetDressing\\Box.nif\0");
        assert_eq!(r.subs[2].data, b"Other.nif\0");
        let mut t = rec(b"TXST", &[(b"MNAM", b"Decals\\Blood.bgsm\0")]);
        reloc.apply(&mut t, &[Kind::Str]);
        assert_eq!(t.subs[0].data, b"FO76\\Decals\\Blood.bgsm\0");
        let mut i = rec(b"IMGS", &[(b"TX00", b"Textures\\LUT\\a.dds\0")]);
        reloc.apply(&mut i, &[Kind::Str]);
        assert_eq!(i.subs[0].data, b"FO76\\LUT\\a.dds\0");
    }

    #[test]
    fn relocated_sky_textures_move_in_weather_layers_and_climates_only() {
        let reloc = Relocation { members: ["textures/sky/sun.dds"].map(String::from).into_iter().collect(), namespace: "FalloutNV".into(), legacy_texture_sets: false };
        let mut climate = rec(b"CLMT", &[(b"FNAM", b"Sky\\Sun.dds\0"), (b"GNAM", b"Sky\\SunGlare.dds\0")]);
        reloc.apply(&mut climate, &[Kind::Str; 2]);
        assert_eq!(climate.subs[0].data, b"FalloutNV\\Sky\\Sun.dds\0");
        assert_eq!(climate.subs[1].data, b"Sky\\SunGlare.dds\0");
        // `<0TX` is layer 12, FO4's fog ring.
        let mut weather = rec(b"WTHR", &[(b"00TX", b"Sky\\Sun.dds\0"), (b"FNAM", b"Sky\\Sun.dds\0"), (b"<0TX", b"Sky\\Sun.dds\0")]);
        reloc.apply(&mut weather, &[Kind::Str; 3]);
        assert_eq!(weather.subs[0].data, b"FalloutNV\\Sky\\Sun.dds\0");
        assert_eq!(weather.subs[1].data, b"Sky\\Sun.dds\0");
        assert_eq!(weather.subs[2].data, b"FalloutNV\\Sky\\Sun.dds\0");
    }

    #[test]
    fn relocated_effect_shader_water_and_distant_terrain_textures_move() {
        let reloc = Relocation {
            members: ["textures/effects/gradients/gradredench.dds", "textures/water/tentacle_n.dds"].map(String::from).into_iter().collect(),
            namespace: "Skyrim".into(),
            legacy_texture_sets: true,
        };
        let mut shader = rec(b"EFSH", &[(b"NAM8", b"Effects\\Gradients\\GradRedEnch.dds\0"), (b"ICON", b"Effects\\Fill.dds\0")]);
        reloc.apply(&mut shader, &[Kind::Str; 2]);
        assert_eq!(shader.subs[0].data, b"Skyrim\\Effects\\Gradients\\GradRedEnch.dds\0");
        assert_eq!(shader.subs[1].data, b"Effects\\Fill.dds\0");
        let mut water = rec(b"WATR", &[(b"NAM2", b"data\\Textures\\Water\\Tentacle_n.dds\0")]);
        reloc.apply(&mut water, &[Kind::Str]);
        assert_eq!(water.subs[0].data, b"Data\\Textures\\Skyrim\\Water\\Tentacle_n.dds\0");
    }

    #[test]
    fn legacy_outfit_models_and_texture_sets_follow_their_relocation() {
        let reloc = Relocation { members: ["meshes/armor/x/outfitm.nif"].map(String::from).into_iter().collect(), namespace: "FNV".into(), legacy_texture_sets: false };
        let mut r = rec(b"ARMA", &[(b"MOD2", b"Armor\\X\\OutfitM.nif\0"), (b"MOD4", b"Armor\\X\\OutfitM_1stPerson.nif\0")]);
        reloc.apply(&mut r, &[Kind::Str; 2]);
        assert_eq!(r.subs[1].data, b"FNV\\Armor\\X\\OutfitM_1stPerson.nif\0");
        let mut ground = rec(b"ARMO", &[(b"MOD2", b"Armor\\X\\OutfitM_ground.nif\0")]);
        reloc.apply(&mut ground, &[Kind::Str]);
        assert_eq!(ground.subs[0].data, b"FNV\\Armor\\X\\OutfitM_ground.nif\0");
        {
            let reloc = Relocation { members: ["textures/armor/a_n.dds"].map(String::from).into_iter().collect(), namespace: "Skyrim".into(), legacy_texture_sets: true };
            let mut t = rec(b"TXST", &[(b"TX01", b"Armor\\A_n.dds\0"), (b"TX07", b"armor\\a_s.dds\0")]);
            reloc.apply(&mut t, &[Kind::Str; 2]);
            assert_eq!(t.subs[0].data, b"Skyrim/armor/a_n.dds\0");
            assert_eq!(t.subs[1].data, b"Skyrim/armor/a_s.dds\0");
        }
    }
}
