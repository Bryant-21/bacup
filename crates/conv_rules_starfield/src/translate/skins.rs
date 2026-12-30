//! The bodies of people with a baked Starfield face. FO4 blends an actor's `QNAM` tone onto the body texture as soft light, which
//! reaches only from the texture's square to its square root: FO4's own body never gets as light as most Starfield faces. The
//! light and the middle tones wear a copy of FO4's skin whose textures `conversion_native::starfield_facegen` lightens.

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_core::plugin::Sub;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, Site, SiteKind};
use conv_translate::world::World;

const REGISTRY: &str = "starfield/skins";

pub struct Skin {
    pub name: &'static str,
    /// A texture channel `x` becomes `1 - (1 - x)^power`.
    pub power: [f32; 3],
    /// The first darker `STON` tone.
    until: u8,
}

pub const SKINS: [Skin; 2] = [Skin { name: "Light", power: [4.30, 2.34, 2.14], until: 3 }, Skin { name: "Medium", power: [1.85, 1.16, 1.00], until: 6 }];

/// `QNAM` per sex and tone: what gives the body's neck the median colour between the neck and the cheeks of the baked faces.
const TONES: [[[f32; 3]; 9]; 2] = [
    [[1.00, 0.98, 0.95], [0.72, 0.89, 0.89], [0.36, 0.70, 0.72], [0.90, 0.91, 0.91], [0.81, 0.93, 0.93], [0.73, 0.80, 0.79], [1.00, 0.83, 0.80], [0.77, 0.63, 0.63], [0.56, 0.50, 0.50]],
    [[0.72, 0.94, 0.98], [0.61, 0.84, 0.86], [0.22, 0.63, 0.68], [0.98, 0.99, 0.98], [0.81, 0.92, 0.93], [0.69, 0.81, 0.83], [0.92, 0.74, 0.74], [0.78, 0.63, 0.63], [0.63, 0.55, 0.54]],
];

/// FO4's diffuse textures of a naked human, under `textures/`.
pub const TEXTURES: [&str; 4] = [
    "actors/character/basehumanmale/basemalebody_d.dds",
    "actors/character/basehumanfemale/femalebody_d.dds",
    "actors/character/basehumanmale/basemalehands_d.dds",
    "actors/character/basehumanfemale/basefemalehands_d.dds",
];

/// A skin's copy of one of [`TEXTURES`], under `textures/`.
pub fn texture(skin: &Skin, vanilla: &str) -> String {
    format!("actors/character/starfieldskin/{}_{}", skin.name.to_ascii_lowercase(), vanilla.rsplit('/').next().unwrap_or(vanilla))
}

/// FO4 `SkinNaked` with what it is made of, each before the records that name it.
const RECORDS: [u32; 7] = [0x03EDE8, 0x0F7E66, 0x03EDEA, 0x037237, 0x000D6C, 0x000D67, 0x000D64];

pub(super) fn tone(ston: u8, female: bool) -> Vec<u8> {
    TONES[usize::from(female)][usize::from(ston.min(8))].into_iter().chain([1.0]).flat_map(f32::to_le_bytes).collect()
}

/// The skin of a tone, `None` where FO4's own reaches it.
pub(super) fn skin(world: &World, ston: u8) -> Option<FormKey> {
    let at = SKINS.iter().position(|s| ston < s.until)?;
    world.registries.try_get::<FormKey>(REGISTRY)?.get(at).copied()
}

/// A generated record: its head, subrecords and links.
pub type Generated = (TRec, Vec<Sub>, Vec<Site>);

pub fn seed(world: &mut World, state: &mut MapperState) -> Result<Vec<Generated>, ConversionError> {
    let Some(fo4) = world.masters.iter().find(|m| m.name.eq_ignore_ascii_case("Fallout4.esm")).cloned() else { return Ok(Vec::new()) };
    let Some(vanilla) = RECORDS.iter().map(|id| fo4.read(*id)).collect::<Option<Vec<_>>>() else { return Ok(Vec::new()) };
    let reserved = state.reserved.clone();
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00FF_FFFF));
    let made = SKINS.iter().map(|skin| copy(world, state, skin, &vanilla)).collect::<Result<Vec<_>, _>>();
    state.reserved = reserved;
    let made = made?;
    world.registries.insert(REGISTRY, made.iter().filter_map(|records| records.last()).map(|(head, ..)| head.key).collect::<Vec<FormKey>>());
    Ok(made.into_iter().flatten().collect())
}

fn copy(world: &mut World, state: &mut MapperState, skin: &Skin, vanilla: &[conv_core::plugin::Rec]) -> Result<Vec<Generated>, ConversionError> {
    let mut keys: Vec<(u32, FormKey)> = Vec::new();
    let mut out = Vec::new();
    for rec in vanilla {
        let mut mapper = Mapper { state: &mut *state, map: &mut world.mapper };
        let key = mapper.allocate_keyed_unmapped(&ConverterKey::new("SKIN.starfield", format_args!("{}|{:06X}", skin.name, rec.form_id)))?;
        mapper.add_mapping(key, key);
        let (mut subs, mut sites) = (rec.subs.clone(), Vec::new());
        for (at, sub) in subs.iter_mut().enumerate() {
            match &sub.sig {
                b"EDID" => sub.data = [b"B21_Starfield", skin.name.as_bytes(), &sub.data].concat(),
                b"TX00" => {
                    let path = String::from_utf8_lossy(&sub.data).trim_end_matches('\0').replace('\\', "/").to_ascii_lowercase();
                    sub.data = [texture(skin, &path).replace('/', "\\").as_bytes(), &[0]].concat();
                }
                b"NAM0" | b"NAM1" | b"MODL" if sub.data.len() == 4 => {
                    let raw = u32::from_le_bytes([sub.data[0], sub.data[1], sub.data[2], sub.data[3]]);
                    if let Some((_, key)) = keys.iter().find(|(id, _)| *id == raw) {
                        sites.push(Site { sub: at as u32, off: 0, kind: SiteKind::FormRef(*key) });
                    }
                }
                _ => {}
            }
        }
        keys.push((rec.form_id, key));
        let head = TRec { sig: rec.sig, key, flags: rec.flags & !0x0004_0000, version_control: 0, form_version: rec.form_version, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        out.push((head, subs, sites));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FO4's soft light, on stored channel values.
    fn soft_light(base: f32, tone: f32) -> f32 {
        if tone < 0.5 { 2.0 * base * tone + (1.0 - 2.0 * tone) * base * base } else { base.sqrt() * (2.0 * tone - 1.0) + (1.0 - tone) * 2.0 * base }
    }

    #[test]
    fn every_tone_is_darker_than_the_one_before() {
        // The neck of FO4's body textures.
        let necks = [[93.0, 73.0, 51.0], [93.0, 69.0, 49.0]];
        for (female, neck) in necks.iter().enumerate() {
            let shown: Vec<f32> = (0..9u8)
                .map(|ston| {
                    let power = SKINS.iter().find(|s| ston < s.until).map_or([1.0; 3], |s| s.power);
                    (0..3).map(|c| soft_light(1.0 - (1.0 - neck[c] / 255.0_f32).powf(power[c]), TONES[female][usize::from(ston)][c])).sum()
                })
                .collect();
            assert!(shown.windows(2).all(|w| w[1] < w[0] + 0.01), "{shown:?}");
            assert!((shown[0] * 85.0 - 188.0).abs() < 8.0 && (shown[8] * 85.0 - 77.0).abs() < 6.0, "{shown:?}");
        }
    }
}
