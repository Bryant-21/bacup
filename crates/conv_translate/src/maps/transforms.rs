//! The map's named transforms on one subrecord of a [`Cand`].
//!
//! A transform switches on the subrecord's [`Kind`] (`Bytes`/`Relaid` = bytes, `Str` = string,
//! `Uint`/`Int`/`Float` = the scalars). Six of the fifteen only act on shapes the decoder never builds for the
//! fields the five pair maps name, so on raw records they are the identity:
//!
//! - `trim_languages` (a `Struct` with `Values`; lstrings decode to text sites),
//! - `strip_subfields` (named on `MODL`/`MOD2`–`MOD4`, which are zstrings or FormIDs),
//! - `translate_conditions` / `translate_effects` (a `List` of condition / effect structs; each `CTDA`
//!   and `EFID` is its own subrecord),
//! - `scale_nested` and `enum_map` (named only on `Data` / `Flags`, which are not subrecord signatures).
//!
//! A pre hook that builds those shapes states the target bytes itself.

use std::collections::HashMap;

use serde_json::Value;

use crate::default::Kind;
use crate::driver::Cand;
use crate::site::FormKey;
use crate::world::World;

#[derive(Debug)]
pub enum Transform {
    /// `remap_formkey`: plugin-name substrings in zstrings (`list_filters` act on structs: identity).
    RemapFormkey { from: String, to: String },
    DnamToIntv,
    WrapInList,
    Fo76ScolStatic { plugin: String },
    Fo76MiscComponents { plugin: String },
    VenpToVenv,
    RemapEnum { max: i64, default: i64, mapping: HashMap<i64, i64> },
    RewriteCreatureAnam,
    RgdlToBodtDefault,
    /// The six struct/list transforms above, `identity`.
    Identity,
}

impl Transform {
    pub fn parse(config: &Value) -> Option<Self> {
        let s = |key: &str| config.get(key).and_then(Value::as_str);
        Some(match s("type").unwrap_or("unknown") {
            "remap_formkey" => match (s("source_esm").unwrap_or(""), s("target_esm").unwrap_or("")) {
                ("", _) | (_, "") => Transform::Identity,
                (from, to) => Transform::RemapFormkey { from: from.into(), to: to.into() },
            },
            "dnam_to_intv" => Transform::DnamToIntv,
            "wrap_in_list" => Transform::WrapInList,
            "fo76_scol_static" => match s("source_esm").unwrap_or("SeventySix.esm") {
                "" => Transform::Identity,
                p => Transform::Fo76ScolStatic { plugin: p.into() },
            },
            "fo76_misc_components" => Transform::Fo76MiscComponents { plugin: s("source_esm").unwrap_or("SeventySix.esm").into() },
            "venp_to_venv" => Transform::VenpToVenv,
            "remap_enum" => Transform::RemapEnum {
                max: config.get("max_value").and_then(Value::as_i64).unwrap_or(0),
                default: config.get("default").and_then(Value::as_i64).unwrap_or(0),
                mapping: config
                    .get("mapping")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_i64()?)))
                    .collect(),
            },
            "rewrite_creature_anam" => Transform::RewriteCreatureAnam,
            "rgdl_to_bodt_default" => Transform::RgdlToBodtDefault,
            "identity" | "trim_languages" | "strip_subfields" | "translate_conditions" | "translate_effects" | "scale_nested" | "enum_map" => Transform::Identity,
            _ => return None,
        })
    }

    pub fn acts_on(&self, kind: Kind) -> bool {
        match self {
            Transform::Identity => false,
            Transform::RemapFormkey { .. } | Transform::RewriteCreatureAnam => kind == Kind::Str,
            Transform::DnamToIntv | Transform::Fo76ScolStatic { .. } | Transform::Fo76MiscComponents { .. } | Transform::VenpToVenv => kind.is_bytes(),
            Transform::RemapEnum { .. } => matches!(kind, Kind::Int(_) | Kind::Uint(_) | Kind::Float | Kind::Str),
            Transform::WrapInList | Transform::RgdlToBodtDefault => true,
        }
    }

    pub fn apply(&self, world: &World, c: &mut Cand, at: usize) {
        let kind = c.kinds[at];
        let data = &c.rec.subs[at].data;
        match self {
            Transform::Identity => {}
            Transform::RemapFormkey { from, to } => {
                if kind == Kind::Str {
                    let text = crate::default::zstring(data);
                    if text.contains(from.as_str()) {
                        set_str(c, at, &text.replace(from.as_str(), to));
                    }
                }
            }
            Transform::DnamToIntv => {
                if kind.is_bytes() && data.len() >= 6 {
                    let priority = f32::from_le_bytes(data[0..4].try_into().unwrap());
                    let count = [data[4], data[5]];
                    let priority = if priority.is_finite() { priority.round().clamp(0.0, u16::MAX as f32) as u16 } else { 0 };
                    let out = [count[0], count[1], priority.to_le_bytes()[0], priority.to_le_bytes()[1]].to_vec();
                    c.rec.replace_data(at, out);
                }
            }
            Transform::WrapInList => {
                // A count struct matches no FO4 field by name, so the payload is empty (FO4 `NAM1` is `unused` bytes).
                c.rec.replace_data(at, Vec::new());
                c.kinds[at] = Kind::Fitted;
            }
            Transform::Fo76ScolStatic { plugin } => {
                if !kind.is_bytes() {
                    return;
                }
                if data.len() < 4 {
                    let mut padded = data.clone();
                    padded.resize(4, 0);
                    c.rec.replace_data(at, padded);
                    return;
                }
                let raw = u32::from_le_bytes(data[0..4].try_into().unwrap());
                if raw == 0 {
                    c.rec.replace_data(at, vec![0; 4]);
                    return;
                }
                let Some(plugin) = world.names.get(plugin) else { return };
                c.rec.replace_data(at, vec![0; 4]);
                c.rec.set_form_ref(at, 0, FormKey { plugin, local: raw & 0x00FF_FFFF });
                c.kinds[at] = Kind::FormId;
            }
            Transform::Fo76MiscComponents { plugin } => {
                if !kind.is_bytes() || !data.len().is_multiple_of(8) {
                    return;
                }
                let Some(plugin) = world.names.get(plugin) else { return };
                let rows: Vec<(u32, u32)> = data.chunks_exact(8).map(|r| (u32::from_le_bytes(r[0..4].try_into().unwrap()), u32::from_le_bytes(r[4..8].try_into().unwrap()))).collect();
                let mut out = Vec::with_capacity(data.len());
                for (_, quantity) in &rows {
                    out.extend_from_slice(&[0; 4]);
                    out.extend_from_slice(&quantity_keyword_count(*quantity).unwrap_or(1).to_le_bytes());
                }
                c.rec.replace_data(at, out);
                for (i, (component, _)) in rows.iter().enumerate() {
                    if component & 0x00FF_FFFF != 0 {
                        c.rec.set_form_ref(at, 8 * i, FormKey { plugin, local: component & 0x00FF_FFFF });
                    }
                }
                c.kinds[at] = Kind::Fitted;
            }
            Transform::VenpToVenv => {
                if kind.is_bytes() && data.len() >= 11 {
                    let radius = u16::try_from(u32::from_le_bytes(data[4..8].try_into().unwrap())).unwrap_or(u16::MAX);
                    let mut out = vec![0u8; 12];
                    out[0..4].copy_from_slice(&data[0..4]);
                    out[4..6].copy_from_slice(&radius.to_le_bytes());
                    out[8..11].copy_from_slice(&data[8..11]);
                    c.rec.replace_data(at, out);
                }
            }
            Transform::RemapEnum { max, default, mapping } => {
                let (value, width) = match kind {
                    Kind::Int(w) => (int_le(data, true), w),
                    Kind::Uint(w) => (int_le(data, false), w),
                    Kind::Float if data.len() >= 4 => (f32::from_le_bytes(data[0..4].try_into().unwrap()) as i64, 4),
                    Kind::Str => match crate::default::zstring(data).parse::<i64>() {
                        Ok(v) => (v, 4),
                        Err(_) => return,
                    },
                    _ => return,
                };
                let out = if (0..=*max).contains(&value) { value } else { mapping.get(&value).copied().unwrap_or(*default) };
                c.rec.replace_data(at, out.to_le_bytes()[..width as usize].to_vec());
                c.kinds[at] = Kind::Int(width);
            }
            Transform::RewriteCreatureAnam => {
                if kind != Kind::Str {
                    return;
                }
                let path = crate::default::zstring(data).replace('\\', "/");
                let parts: Vec<&str> = path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
                let dir = parts[..parts.len().saturating_sub(1)]
                    .iter()
                    .position(|p| p.eq_ignore_ascii_case("actors") || p.eq_ignore_ascii_case("creatures"))
                    .and_then(|i| parts.get(i + 1));
                if let Some(name) = dir {
                    set_str(c, at, &format!("Actors\\{name}\\{name}Project.hkx"));
                }
            }
            Transform::RgdlToBodtDefault => {
                // shortcut: the BODT struct is not laid out; RGDL is not an FO4 record, so the record is dropped as an
                // unsupported target right after the map. Lay it out if a pair ever keeps RGDL.
                c.rec.replace_data(at, Vec::new());
                c.kinds[at] = Kind::Fitted;
            }
        }
    }
}

fn set_str(c: &mut Cand, at: usize, text: &str) {
    let mut data = text.as_bytes().to_vec();
    data.push(0);
    c.rec.replace_data(at, data);
}

fn int_le(data: &[u8], signed: bool) -> i64 {
    let n = data.len().min(8);
    let mut b = [0u8; 8];
    b[..n].copy_from_slice(&data[..n]);
    if signed && n > 0 && n < 8 && data[n - 1] & 0x80 != 0 {
        b[n..].fill(0xFF);
    }
    i64::from_le_bytes(b)
}

fn quantity_keyword_count(raw: u32) -> Option<u32> {
    match raw & 0x00ff_ffff {
        0x0015ff => Some(1),  // ComponentQuantity_Scrap_Singular
        0x11c726 => Some(1),  // ComponentQuantityLow
        0x11c725 => Some(2),  // ComponentQuantityMedium
        0x11c729 => Some(3),  // ComponentQuantityHigh
        0x06a3ae => Some(1),  // ComponentQuantityRare
        0x3d0f71 => Some(10), // ComponentQuantityBulk
        0x59f11e => Some(10), // ComponentQuantity_CustomerService_Bulk
        0x5c3007 => Some(1),  // ATX_ComponentQuantity_Scrapball_Level1_SP1
        0x5c3005 => Some(2),  // ATX_ComponentQuantity_Scrapball_Level2
        0x5c3006 => Some(3),  // ATX_ComponentQuantity_Scrapball_Level3
        0x8b0962 => Some(1),  // PTS_ComponentQuantity
        _ => None,
    }
}

