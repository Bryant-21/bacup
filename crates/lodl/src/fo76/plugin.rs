//! What the converted plugin says about one worldspace: its defaults, every cell's water, its LTEX records, its water
//! types' NAM0 and its placed water. Forms stay as the plugin stores them (top byte = its own master index).

use std::collections::{HashMap, HashSet};

use esp_authoring_core::plugin_runtime::{
    ParsedItem, ParsedRecord, ParsedSubrecord, effective_subrecords_for_record, parse_plugin_file,
};

const FLOW_COPY_PREFIX: &str = "B21_FO76_Flow";
const NO_WATER_SENTINELS: [u32; 3] = [0xFF7F_FFFF, 0x7F7F_FFFF, 0x4F7F_FFC9];
const RECORD_DELETED: u32 = 0x20;
const RECORD_PERSISTENT: u32 = 0x400;
const RECORD_INITIALLY_DISABLED: u32 = 0x800;

/// A placed water activator. `water` is its base WATR with flow copies collapsed.
pub struct Placed {
    pub model: String,
    pub water: u32,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: f32,
}

pub struct World {
    pub edid: String,
    /// The plugin's masters, then itself.
    pub plugins: Vec<String>,
    pub own: u32,
    pub default_land: f32,
    pub default_water_height: f32,
    pub default_water_type: u32,
    /// Exterior cells by grid: Some((height, WATR)) where DATA has the has-water bit.
    pub cells: HashMap<(i32, i32), Option<(f32, u32)>>,
    /// The plugin's own LTEX object ids.
    pub ltex: HashSet<u32>,
    pub gcvr_records: usize,
    pub velocity: HashMap<u32, (f32, f32)>,
    pub placed: Vec<Placed>,
    /// Flow copies (WATR + ACTI) folded back into their base form.
    pub collapsed: usize,
}

impl World {
    /// Inclusive (min_x, min_y, max_x, max_y) of the worldspace's cells.
    pub fn cell_bounds(&self) -> Option<(i32, i32, i32, i32)> {
        let mut it = self.cells.keys();
        let &(x, y) = it.next()?;
        Some(it.fold((x, y, x, y), |(a, b, c, d), &(x, y)| (a.min(x), b.min(y), c.max(x), d.max(y))))
    }
}

/// The base EDID of a flow copy `B21_FO76_Flow{deg:03}_<base>`; None for any other EDID.
pub fn flow_copy_base(edid: &str) -> Option<&str> {
    let rest = edid.strip_prefix(FLOW_COPY_PREFIX)?;
    let (deg, base) = (rest.get(..3)?, rest.get(3..)?);
    let base = base.strip_prefix('_')?;
    (deg.bytes().all(|b| b.is_ascii_digit()) && !base.is_empty()).then_some(base)
}

/// copy form -> base form, for every record whose EDID is a flow copy of another record of the same signature.
pub fn collapse_flow_copies(records: &[(&str, u32, &str)]) -> HashMap<u32, u32> {
    let by_edid: HashMap<(&str, &str), u32> = records.iter().map(|&(sig, f, e)| ((sig, e), f)).collect();
    records
        .iter()
        .filter_map(|&(sig, f, e)| Some((f, *by_edid.get(&(sig, flow_copy_base(e)?))?)))
        .collect()
}

fn sub<'a>(subs: &'a [ParsedSubrecord], sig: &str) -> Option<&'a [u8]> {
    subs.iter().find(|s| s.signature.as_str() == sig).map(|s| &s.data[..])
}
fn u32_at(d: Option<&[u8]>, at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d?.get(at..at + 4)?.try_into().ok()?))
}
fn f32_at(d: Option<&[u8]>, at: usize) -> Option<f32> {
    u32_at(d, at).map(f32::from_bits)
}
fn zstring(d: Option<&[u8]>) -> String {
    let d = d.unwrap_or_default();
    let end = d.iter().position(|&b| b == 0).unwrap_or(d.len());
    String::from_utf8_lossy(&d[..end]).into_owned()
}

fn walk_all<'a>(items: &'a [ParsedItem], f: &mut impl FnMut(&'a ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(r) => f(r),
            ParsedItem::Group(g) => walk_all(&g.children, f),
        }
    }
}

/// The resolved water height of a cell: XCLW unless absent or a no-water sentinel, else the world default.
pub fn resolve_water_height(xclw: Option<u32>, default: f32) -> f32 {
    match xclw {
        Some(bits) if !NO_WATER_SENTINELS.contains(&bits) => f32::from_bits(bits),
        _ => default,
    }
}

pub fn read(path: &str, worldspace: &str) -> Result<World, String> {
    let plugin = parse_plugin_file(path, Some("fo4".into()), false).map_err(|e| format!("cannot parse {path}: {e}"))?;
    let own = (plugin.header.masters.len() & 0xFF) as u32;
    let mut plugins = plugin.header.masters.clone();
    plugins.push(plugin.plugin_name.clone());

    // Pass 1: the plugin's own WATR / ACTI / LTEX / GCVR, wherever they sit.
    let mut named: Vec<(&'static str, u32, String)> = Vec::new();
    let mut ltex = HashSet::new();
    let mut gcvr_records = 0;
    let mut nam0: HashMap<u32, (f32, f32)> = HashMap::new();
    let mut acti_water: HashMap<u32, (u32, String)> = HashMap::new();
    walk_all(&plugin.root_items, &mut |r| {
        if r.form_id >> 24 != own {
            return;
        }
        let sig = match r.signature.as_str() {
            "WATR" => "WATR",
            "ACTI" => "ACTI",
            "LTEX" => {
                ltex.insert(r.form_id & 0xFF_FFFF);
                return;
            }
            "GCVR" => {
                gcvr_records += 1;
                return;
            }
            _ => return,
        };
        let subs = effective_subrecords_for_record(r);
        named.push((sig, r.form_id, zstring(sub(&subs, "EDID"))));
        if sig == "WATR" {
            if let (Some(x), Some(y)) = (f32_at(sub(&subs, "NAM0"), 0), f32_at(sub(&subs, "NAM0"), 4)) {
                nam0.insert(r.form_id, (x, y));
            }
        } else if let Some(w) = u32_at(sub(&subs, "WNAM"), 0).filter(|&w| w != 0) {
            acti_water.insert(r.form_id, (w, zstring(sub(&subs, "MODL"))));
        }
    });
    let pairs: Vec<(&str, u32, &str)> = named.iter().map(|(s, f, e)| (*s, *f, e.as_str())).collect();
    let base = collapse_flow_copies(&pairs);
    let canon = |f: u32| base.get(&f).copied().unwrap_or(f);
    let velocity = nam0.into_iter().filter(|(f, _)| !base.contains_key(f)).collect();

    // Pass 2: the worldspace record and its children.
    let mut world = None;
    for item in &plugin.root_items {
        let ParsedItem::Group(top) = item else { continue };
        if top.group_type != 0 || &top.label != b"WRLD" {
            continue;
        }
        let mut wrld_id = None;
        for child in &top.children {
            match child {
                ParsedItem::Record(r) if r.signature.as_str() == "WRLD" => {
                    let subs = effective_subrecords_for_record(r);
                    if zstring(sub(&subs, "EDID")).eq_ignore_ascii_case(worldspace) {
                        let dnam = sub(&subs, "DNAM");
                        world = Some(World {
                            edid: zstring(sub(&subs, "EDID")),
                            plugins: plugins.clone(),
                            own,
                            default_land: f32_at(dnam, 0).unwrap_or(0.0),
                            default_water_height: f32_at(dnam, 4).unwrap_or(0.0),
                            default_water_type: canon(u32_at(sub(&subs, "NAM2"), 0).unwrap_or(0)),
                            cells: HashMap::new(),
                            ltex: std::mem::take(&mut ltex),
                            gcvr_records,
                            velocity: HashMap::new(),
                            placed: Vec::new(),
                            collapsed: base.len(),
                        });
                        wrld_id = Some(r.form_id);
                    }
                }
                ParsedItem::Group(g) if g.group_type == 1 && Some(u32::from_le_bytes(g.label)) == wrld_id => {
                    let w = world.as_mut().unwrap();
                    walk_all(&g.children, &mut |r| world_record(w, r, &canon, &acti_water));
                }
                _ => {}
            }
        }
    }
    let mut w = world.ok_or_else(|| format!("no WRLD {worldspace} in {path}"))?;
    w.velocity = velocity;
    Ok(w)
}

fn world_record(
    w: &mut World,
    r: &ParsedRecord,
    canon: &impl Fn(u32) -> u32,
    acti_water: &HashMap<u32, (u32, String)>,
) {
    match r.signature.as_str() {
        "CELL" if r.flags & RECORD_PERSISTENT == 0 => {
            let subs = effective_subrecords_for_record(r);
            let (Some(x), Some(y)) = (u32_at(sub(&subs, "XCLC"), 0), u32_at(sub(&subs, "XCLC"), 4)) else { return };
            let has_water = sub(&subs, "DATA").and_then(|d| d.first()).is_some_and(|&f| f & 0x02 != 0);
            let water = has_water.then(|| {
                let h = resolve_water_height(u32_at(sub(&subs, "XCLW"), 0), w.default_water_height);
                let t = u32_at(sub(&subs, "XCWT"), 0).filter(|&t| t != 0).map_or(w.default_water_type, canon);
                (h, t)
            });
            w.cells.insert((x as i32, y as i32), water);
        }
        "REFR" if r.flags & (RECORD_DELETED | RECORD_INITIALLY_DISABLED) == 0 => {
            let subs = effective_subrecords_for_record(r);
            let Some(base) = u32_at(sub(&subs, "NAME"), 0) else { return };
            let Some((water, model)) = acti_water.get(&canon(base)) else { return };
            let data = sub(&subs, "DATA");
            let f = |i: usize| f32_at(data, i * 4).unwrap_or(0.0);
            w.placed.push(Placed {
                model: model.clone(),
                water: canon(*water),
                pos: [f(0), f(1), f(2)],
                rot: [f(3), f(4), f(5)],
                scale: f32_at(sub(&subs, "XSCL"), 0).unwrap_or(1.0),
            });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_copies_collapse_to_their_base_by_edid() {
        assert_eq!(flow_copy_base("B21_FO76_Flow045_RiverWater"), Some("RiverWater"));
        assert_eq!(flow_copy_base("B21_FO76_Flow45_RiverWater"), None);
        assert_eq!(flow_copy_base("B21_FO76_Flow045_"), None);
        assert_eq!(flow_copy_base("RiverWater"), None);
        let recs = [
            ("WATR", 0x0700_0010, "RiverWater"),
            ("WATR", 0x0700_0020, "B21_FO76_Flow045_RiverWater"),
            ("WATR", 0x0700_0021, "B21_FO76_Flow090_RiverWater"),
            ("ACTI", 0x0700_0030, "RiverPlane"),
            ("ACTI", 0x0700_0031, "B21_FO76_Flow090_RiverPlane"),
            // a copy whose base is another signature's EDID stays itself
            ("ACTI", 0x0700_0032, "B21_FO76_Flow090_RiverWater"),
            ("WATR", 0x0700_0040, "B21_FO76_Flow000_Missing"),
        ];
        let m = collapse_flow_copies(&recs);
        assert_eq!(m.get(&0x0700_0020), Some(&0x0700_0010));
        assert_eq!(m.get(&0x0700_0021), Some(&0x0700_0010));
        assert_eq!(m.get(&0x0700_0031), Some(&0x0700_0030));
        assert_eq!(m.len(), 3);
    }
}
