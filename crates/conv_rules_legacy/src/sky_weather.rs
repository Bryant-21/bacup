//! Projects legacy weather image spaces onto FO4. FO4 has no WRLD.INAM; its weathers own the base image spaces. A weather
//! reached from exactly one worldspace image space (WRLD.CNAM → CLMT.WLST, or REGN.RDWT) gets a copy of it per period,
//! carrying that period's legacy IMAD cinematic grade and FO4's exterior exposure units. Oblivion weathers name vanilla
//! `CW_Clear*` image spaces and only the sky bake runs. Skyrim weathers name their own, in Skyrim's HDR units.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};
use conv_translate::maps::layouts::LEGACY_TO_FO4_WEATHER_PERIODS;
use rustc_hash::FxHashMap;
use std::cmp::Reverse;
use std::collections::BTreeMap;

use crate::Sig;

pub const PROJECT_WEATHER_IMAGE_SPACES: RuleFactory = RuleFactory { name: "project_legacy_weather_image_spaces", build };

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let fo3 = run.source_game.eq_ignore_ascii_case("fo3");
    let oblivion = run.source_game.eq_ignore_ascii_case("oblivion");
    let skyrim = run.source_game.eq_ignore_ascii_case("skyrimse");
    let applies = (fo3 || oblivion || skyrim || run.source_game.eq_ignore_ascii_case("fnv")) && run.target_game.eq_ignore_ascii_case("fo4");
    Ok(applies.then(|| Box::new(Rules { fo3, oblivion, skyrim }) as Box<dyn RuleSet>))
}

struct Rules {
    fo3: bool,
    oblivion: bool,
    skyrim: bool,
}

fn first_form_id(rec: &Rec, sig: &Sig) -> Option<u32> {
    rec.subs.iter().find(|s| s.sig == *sig && s.data.len() == 4).map(|s| u32::from_le_bytes(s.data[..].try_into().unwrap()))
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = PROJECT_WEATHER_IMAGE_SPACES.name;
        let mut report = Report::default();
        let Some(source) = world.source.clone() else {
            report.fail(name, "missing source".into());
            return report;
        };
        if self.oblivion {
            let edits = bake_vanilla_image_sky(world, &source);
            report.changed(name, edits.len());
            world.commit(edits);
            return report;
        }
        let own = source.own_index();
        let in_source = |raw: u32| ((raw >> 24).min(own) << 24) | (raw & 0x00FF_FFFF);
        let mut weather_images: BTreeMap<u32, (FormKey, FxHashMap<FormKey, u32>)> = BTreeMap::new();
        let mut world_images: FxHashMap<u32, FormKey> = FxHashMap::default();
        let note = |weather_images: &mut BTreeMap<u32, (FormKey, FxHashMap<FormKey, u32>)>, world: &World<'_>, row: u32, image: FormKey| {
            if let Some(weather) = world.map_source(world.source_key(row)) {
                *weather_images.entry(in_source(row)).or_insert_with(|| (weather, FxHashMap::default())).1.entry(image).or_default() += 1;
            }
        };
        if self.skyrim {
            for &raw in source.form_ids(b"WTHR") {
                if let Some(weather) = world.map_source(world.source_key(raw)) {
                    weather_images.insert(in_source(raw), (weather, FxHashMap::default()));
                }
            }
        }
        for &raw in source.form_ids(b"WRLD") {
            if world.map_source(world.source_key(raw)).is_none() {
                continue;
            }
            let Some(wrld) = source.read(in_source(raw)) else { continue };
            let Some(image) = first_form_id(&wrld, b"INAM").and_then(|image| world.map_source(world.source_key(image))) else { continue };
            world_images.insert(in_source(raw), image);
            let Some(climate) = first_form_id(&wrld, b"CNAM") else { continue };
            // A user mod's worldspace can name a base-game climate, which lives in the converted base, not here.
            let Some(climate) = source.read(in_source(climate)) else { continue };
            for wlst in climate.subs.iter().filter(|s| s.sig == *b"WLST") {
                for row in climate_weathers(&wlst.data, self.fo3) {
                    note(&mut weather_images, world, row, image);
                }
            }
        }
        // Most legacy exterior weathers are region-driven and appear in no climate list. RDWT rows are
        // 12 bytes in FO3 as well as FNV, unlike FO3's 8-byte WLST.
        for &raw in source.form_ids(b"REGN") {
            let Some(regn) = source.read(in_source(raw)) else { continue };
            let Some(image) = first_form_id(&regn, b"WNAM").and_then(|wrld| world_images.get(&in_source(wrld)).copied()) else { continue };
            for rdwt in regn.subs.iter().filter(|s| s.sig == *b"RDWT") {
                for row in climate_weathers(&rdwt.data, false) {
                    note(&mut weather_images, world, row, image);
                }
            }
        }
        // FO3/FNV let an exterior cell carry its own image space. FO4's sky takes a cell's ahead of the weather's, and this
        // one is in legacy HDR units (a dim sun under climbing exposure), so the weather's image serves.
        let mut edits = Vec::new();
        for id in world.target_form_ids(b"CELL") {
            let Some(mut cell) = world.target_record(id) else { continue };
            let exterior = cell.subs.iter().find(|s| s.sig == *b"DATA").is_some_and(|data| data.data.first().is_some_and(|flags| flags & 1 == 0));
            if exterior && cell.subs.iter().any(|s| s.sig == *b"XCIM") {
                cell.subs.retain(|s| s.sig != *b"XCIM");
                edits.push(cell);
            }
        }
        // A script-forced weather has no CLMT or REGN row but still needs an image space: null falls back to FO4's
        // DefaultImageSpace, whose sky scale of 0 turns any blend to a graded weather into a nearly black sky.
        if let Some(image) = most_common_image(&weather_images) {
            for &raw in source.form_ids(b"WTHR") {
                if let Some(weather) = world.map_source(world.source_key(raw)) {
                    weather_images.entry(in_source(raw)).or_insert_with(|| (weather, FxHashMap::from_iter([(image, 1)])));
                }
            }
        }
        let mut graded: BTreeMap<(u32, Option<u32>, usize), u32> = BTreeMap::new();
        let image_sources: FxHashMap<FormKey, FormKey> = world.mappings().filter(|(_, target)| world.is_target_plugin(*target)).map(|(source, target)| (target, source)).collect();
        for (source_weather, (weather, images)) in weather_images {
            if !world.is_target_plugin(weather) {
                continue;
            }
            let Some(rec) = world.target_raw(weather).and_then(|raw| world.target_record(raw)) else { continue };
            let bases = if self.skyrim {
                let Some(own) = own_period_images(&rec) else { continue };
                own
            } else {
                // A shared weather still needs an image space: a null IMSP loses the legacy grade and sky scale.
                // The base only supplies what the weather's own IMAD leaves alone, so the most-reached one serves.
                let image = images.into_iter().filter_map(|(image, reaches)| world.target_raw(image).map(|raw| (reaches, Reverse(raw)))).max();
                let Some((_, Reverse(image))) = image else { continue };
                [image; LEGACY_PERIODS]
            };
            let source_rec = source.read(source_weather);
            let mut period_images = bases;
            for (period, slot) in period_images.iter_mut().enumerate() {
                let image = bases[period];
                let imad = source_rec.as_ref().and_then(|w| first_form_id(w, &[period as u8, b'I', b'A', b'D'])).filter(|id| *id != 0).map(in_source);
                if let Some(id) = graded.get(&(image, imad, period)) {
                    *slot = *id;
                    continue;
                }
                let Some(base) = world.target_record(image) else { continue };
                let Some(subs) = weather_image_subs(&base, imad.and_then(|id| source.read(id)).as_ref(), period, self.skyrim) else { continue };
                let image_id = match image_sources.get(&world.target_key(image)) {
                    Some(source) => conv_core::converter_ids::form(world.name(*source), source.local).to_string(),
                    None => format!("eid:{}", base.first(b"EDID").map(crate::radio::editor_id_of).unwrap_or_default()),
                };
                let imad_id = imad.map_or_else(|| "-".to_string(), |id| crate::source_form(world, id));
                let form_id = match crate::try_keyed_id(world, "IMGS.weather", format_args!("{image_id}|{imad_id}|{period}")) {
                    Ok(id) => id,
                    Err(error) => return crate::failed(report, name, error),
                };
                world.add(Rec { form_id, subs, ..base });
                graded.insert((image, imad, period), form_id);
                *slot = form_id;
            }
            let mut subs: Vec<(Sig, Vec<u8>)> = rec.subs.iter().map(|s| (s.sig, s.data.clone())).collect();
            if self.skyrim {
                subs.retain(|(sig, _)| sig != b"IMSP");
            }
            if set_weather_image_space(&mut subs, period_images) {
                let images = period_images.map(|image| world.target_record(image).and_then(|image| SkyGrade::of(&image)));
                // A Skyrim image space is lowered to FO4's linear grade, so the sky shows the source's own one
                // (only its cinematic and tint are read).
                let (shown_through, pivot) = if self.skyrim {
                    let source_images = source_rec.as_ref().and_then(own_period_images);
                    (source_images.map_or([None; LEGACY_PERIODS], |ids| ids.map(|id| source.read(in_source(id)).as_ref().and_then(SkyGrade::of))), SKYRIM_CONTRAST_PIVOT)
                } else {
                    (images, LEGACY_CONTRAST_PIVOT)
                };
                bake_legacy_sky_grade(&mut subs, &images, &shown_through, pivot, self.skyrim);
                if !self.skyrim {
                    fade_far_fog_into_horizon(&mut subs, &images);
                    match_legacy_day_fog(&mut subs);
                }
                edits.push(Rec { subs: subs.into_iter().map(|(sig, data)| Sub { sig, data }).collect(), ..rec });
            }
        }
        report.changed(name, edits.len());
        world.commit(edits);
        report
    }
}

fn most_common_image(weather_images: &BTreeMap<u32, (FormKey, FxHashMap<FormKey, u32>)>) -> Option<FormKey> {
    let mut counts: BTreeMap<FormKey, u32> = BTreeMap::new();
    for (image, reaches) in weather_images.values().flat_map(|(_, images)| images) {
        *counts.entry(*image).or_default() += reaches;
    }
    counts.into_iter().max_by_key(|(image, count)| (*count, Reverse(*image))).map(|(image, _)| image)
}

/// A Skyrim weather's own image space per legacy period (Skyrim's four IMSP slots, the first four of FO4's
/// eight); a null slot takes the first set one.
fn own_period_images(weather: &Rec) -> Option<[u32; LEGACY_PERIODS]> {
    let imsp = weather.subs.iter().find(|s| s.sig == *b"IMSP" && matches!(s.data.len(), 16 | 32))?;
    let slots: [u32; LEGACY_PERIODS] = std::array::from_fn(|period| u32::from_le_bytes(imsp.data[period * 4..period * 4 + 4].try_into().unwrap()));
    let first = slots.into_iter().find(|image| *image != 0)?;
    Some(slots.map(|image| if image == 0 { first } else { image }))
}

const AFTER_IMSP: [&Sig; 11] =
    [b"WGDR", b"DALC", b"MODL", b"MODT", b"MODC", b"MODS", b"MODF", b"GNAM", b"UNAM", b"VNAM", b"WNAM"];

/// The non-null weather FormIDs of a CLMT.WLST (FO3 rows are 8 bytes, FNV rows 12).
pub fn climate_weathers(wlst: &[u8], fo3: bool) -> impl Iterator<Item = u32> + '_ {
    wlst.chunks_exact(if fo3 { 8 } else { 12 })
        .map(|row| u32::from_le_bytes(row[..4].try_into().unwrap()))
        .filter(|raw| *raw != 0)
}

const LEGACY_PERIODS: usize = 4;
/// `(period, adaptation speed, exposure min, exposure max, sunlight scale, sky scale)` of vanilla `CW_ClearDAWN/DAY/DUSK/NIGHT`:
/// FO4's filmic exterior units, which FO3/FNV's HDR has no equivalent of. The adaptation speed serves Skyrim only.
const FO4_EXTERIOR_PERIODS: [(&str, f32, f32, f32, f32, f32); LEGACY_PERIODS] = [
    ("Sunrise", 5.0, 1.0, 1.9, 1.0, 3.5),
    ("Day", 3.0, 1.6, 3.25, 4.5, 2.4),
    ("Sunset", 5.0, 1.0, 2.0, 1.5, 2.5),
    ("Night", 3.0, 1.0, 4.5, 1.0, 3.0),
];
const FO4_BLOOM_THRESHOLD: f32 = 0.5;
const FO4_BLOOM_SCALE: f32 = 0.2;
const FO4_HNAM_LEN: usize = 36;
/// FO3/FNV IMAD multiplier interpolator slots: `[slot, 'I', 'A', 'D']`; the additive partner sets bit 0x40. 0x06/0x07 are the
/// HDR bloom's Bright Scale/Clamp; the cinematic rows run saturation, contrast pivot (0x12), contrast, brightness.
const IMAD_BRIGHT_SCALE: u8 = 0x06;
const IMAD_BRIGHT_CLAMP: u8 = 0x07;
const IMAD_SATURATION: u8 = 0x11;
const IMAD_CONTRAST: u8 = 0x13;
const IMAD_BRIGHTNESS: u8 = 0x14;

/// Weather IMADs are not animated: the engine holds them at their first key.
fn imad_start(imad: &Rec, sig: Sig, default: f32) -> f32 {
    imad.subs.iter().find(|s| s.sig == sig).and_then(|s| s.data.get(4..8)).map_or(default, |b| f32::from_le_bytes(b.try_into().unwrap()))
}

fn imad_apply(imad: &Rec, slot: u8, base: f32) -> f32 {
    base * imad_start(imad, [slot, b'I', b'A', b'D'], 1.0) + imad_start(imad, [slot | 0x40, b'I', b'A', b'D'], 0.0)
}

fn floats(data: &[u8]) -> Vec<f32> {
    data.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()
}

fn float_bytes(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn editor_id(rec: &Rec) -> String {
    rec.subs.iter().find(|s| s.sig == *b"EDID").map_or_else(String::new, |s| String::from_utf8_lossy(&s.data).trim_end_matches('\0').to_string())
}

/// `None` when `base` lacks FO4's fields. A Skyrim base has no FO4 adaptation speed or bloom, so the period's vanilla
/// exterior ones serve.
fn weather_image_subs(base: &Rec, imad: Option<&Rec>, period: usize, skyrim: bool) -> Option<Vec<Sub>> {
    let field = |sig: &Sig, len: usize| base.subs.iter().find(|s| s.sig == *sig && s.data.len() == len).map(|s| floats(&s.data));
    let (mut hdr, mut cinematic, mut tint) = (field(b"HNAM", FO4_HNAM_LEN)?, field(b"CNAM", 12)?, field(b"TNAM", 16)?);
    let (label, speed, exposure_min, exposure_max, sunlight, sky) = FO4_EXTERIOR_PERIODS[period];
    (hdr[4], hdr[5], hdr[6], hdr[7]) = (exposure_max, exposure_min, sunlight, sky);
    if skyrim {
        (hdr[0], hdr[2], hdr[3]) = (speed, FO4_BLOOM_THRESHOLD, FO4_BLOOM_SCALE);
    }
    let mut name = editor_id(base);
    if let Some(m) = imad {
        // The legacy bloom adds what passes Bright Clamp, times Bright Scale: FO4's threshold and scale.
        // shortcut: the FO4-layout base does not hold the legacy Bright Scale, so a multiplied one scales 1.
        hdr[2] = imad_apply(m, IMAD_BRIGHT_CLAMP, hdr[2]);
        hdr[3] = FO4_BLOOM_SCALE * imad_apply(m, IMAD_BRIGHT_SCALE, 1.0);
        cinematic[0] = imad_apply(m, IMAD_SATURATION, cinematic[0]);
        cinematic[1] = imad_apply(m, IMAD_BRIGHTNESS, cinematic[1]);
        cinematic[2] = imad_apply(m, IMAD_CONTRAST, cinematic[2]);
        // FO4's tint is amount, r, g, b; an IMAD colour key is time, r, g, b, a.
        if let Some(key) = m.subs.iter().find(|s| s.sig == *b"TNAM").and_then(|s| s.data.get(..20)).map(floats).filter(|key| key[4] > 0.0) {
            tint = vec![key[4].clamp(0.0, 1.0), key[1], key[2], key[3]];
        }
        name = format!("{name}_{}", editor_id(m));
    }
    let mut subs = base.subs.clone();
    for sub in &mut subs {
        match &sub.sig {
            b"EDID" => sub.data = format!("{name}_{label}\0").into_bytes(),
            b"HNAM" => sub.data = float_bytes(&hdr),
            b"CNAM" => sub.data = float_bytes(&cinematic),
            b"TNAM" => sub.data = float_bytes(&tint),
            _ => {}
        }
    }
    Some(subs)
}

const SKY_DOME_ROWS: [usize; 3] = [0, 7, 8];
const NAM0_ROW: usize = 32;
const NAM0_LEN: usize = 608;
const SKY_GAMMA: f32 = 2.2;
const LEGACY_LUMA: [f32; 3] = [0.299, 0.587, 0.114];
const FO4_LUMA: [f32; 3] = [0.2125, 0.7154, 0.0721];
/// Night eye adaptation sits far from the lower exposure clamp the bake inverts at, and a near-black sky has
/// no grade worth carrying.
const LEGACY_NIGHT_PERIOD: usize = 3;
const EARLY_SUNRISE_SLOT: usize = 4;
const LEGACY_CONTRAST_PIVOT: f32 = 0.5;
/// Skyrim's ISHDR pivots its contrast on the adapted scene average; 0.2 reproduces a vanilla Whiterun clear-day sky.
const SKYRIM_CONTRAST_PIVOT: f32 = 0.2;

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[derive(Clone, Copy)]
struct SkyGrade {
    tonemap_e: f32,
    exposure: f32,
    sky_scale: f32,
    middle_gray: f32,
    saturation: f32,
    brightness: f32,
    contrast: f32,
    tint_amount: f32,
    tint: [f32; 3],
}

impl SkyGrade {
    fn of(image: &Rec) -> Option<Self> {
        let field = |sig: &Sig, len: usize| image.subs.iter().find(|s| s.sig == *sig && s.data.len() == len).map(|s| floats(&s.data));
        let (hdr, cinematic, tint) = (field(b"HNAM", FO4_HNAM_LEN)?, field(b"CNAM", 12)?, field(b"TNAM", 16)?);
        Some(Self {
            tonemap_e: hdr[1],
            exposure: hdr[5],
            sky_scale: hdr[7],
            middle_gray: hdr[8],
            saturation: cinematic[0],
            brightness: cinematic[1],
            contrast: cinematic[2],
            tint_amount: tint[0],
            tint: [tint[1], tint[2], tint[3]],
        })
    }

    /// FO3/FNV's `ISHDRBLENDINSHADERCIN` and Skyrim's ISHDR grade, on gamma-space colour: FO4 runs the same
    /// grade on linear colour, where a dark saturated sky barely moves.
    fn legacy_graded(&self, rgb: [f32; 3], pivot: f32) -> [f32; 3] {
        let gray = dot(rgb, LEGACY_LUMA);
        rgb.map(|c| gray + (c - gray) * self.saturation).iter().zip(self.tint).map(|(c, tint)| {
            let tinted = c + self.tint_amount * (gray * tint - c);
            (self.contrast * (self.brightness * tinted - pivot) + pivot).clamp(0.0, 1.0)
        }).collect::<Vec<_>>().try_into().unwrap()
    }

    fn bakes(&self) -> bool {
        self.saturation > 0.0 && self.brightness > 0.0 && self.contrast > 0.0 && self.tint_amount < 1.0 && self.exposure > 0.0 && self.sky_scale > 0.0
    }

    fn filmic(&self, x: f32) -> f32 {
        let e = self.tonemap_e;
        let curve = (2.0 * x * (0.3 * x + 0.05) + 0.2 * e) / (2.0 * x * (0.3 * x + 0.5) + 0.06) - e * 10.0 / 3.0;
        curve / ((0.2 * e + 19.376) * 0.040856 - e * 10.0 / 3.0)
    }

    fn inverse_filmic(&self, y: f32) -> f32 {
        let (mut low, mut high) = (0.0_f32, 64.0_f32);
        for _ in 0..48 {
            let mid = (low + high) * 0.5;
            if self.filmic(mid) < y {
                low = mid;
            } else {
                high = mid;
            }
        }
        high
    }

    /// What FO4 shows of a scene-linear colour.
    fn fo4_displayed(&self, linear: [f32; 3]) -> [f32; 3] {
        let tonemapped = linear.map(|c| self.filmic(c * self.exposure));
        let gray = dot(tonemapped, FO4_LUMA);
        let saturated = tonemapped.map(|c| gray + (c - gray) * self.saturation);
        let gray = dot(saturated, FO4_LUMA);
        let pivot = self.middle_gray / self.exposure;
        std::array::from_fn(|i| {
            let tinted = saturated[i] + self.tint_amount * (gray * self.tint[i] - saturated[i]);
            ((tinted * self.brightness - pivot) * self.contrast + pivot).clamp(0.0, 1.0).powf(1.0 / SKY_GAMMA)
        })
    }

    fn fo4_sky_colour(&self, displayed: [f32; 3]) -> [f32; 3] {
        self.fo4_linear(displayed).map(|c| c.powf(1.0 / SKY_GAMMA).clamp(0.0, 1.0))
    }

    /// The scene-linear colour, ahead of SkyScale, that FO4 shows as `displayed`.
    fn fo4_linear(&self, displayed: [f32; 3]) -> [f32; 3] {
        let pivot = self.middle_gray / self.exposure;
        let graded = displayed.map(|c| ((c.powf(SKY_GAMMA) - pivot) / self.contrast + pivot) / self.brightness);
        let gray = dot(graded, FO4_LUMA) / (1.0 - self.tint_amount + self.tint_amount * dot(self.tint, FO4_LUMA));
        let mut colour = [0.0; 3];
        for (out, (c, tint)) in colour.iter_mut().zip(graded.iter().zip(self.tint)) {
            let saturated = (c - self.tint_amount * gray * tint) / (1.0 - self.tint_amount);
            let tonemapped = (gray + (saturated - gray) / self.saturation).max(0.0);
            *out = self.inverse_filmic(tonemapped) / (self.exposure * self.sky_scale);
        }
        colour
    }
}

/// The sky dome's colours rewritten so FO4, through `images`, displays what the source's gamma-space grade (`shown_through`,
/// contrast about `pivot`) displayed. Both engines' sky shaders honour SkyScale, so it is cancelled here, not re-applied.
/// `skyrim` bakes night and the cloud layers too: FO4 draws them through the same SkyScale, up to 3.5, which washed Skyrim's
/// clouds, its horizon fog ring and SkyrimFog's pale night sky out to white.
fn bake_legacy_sky_grade(subs: &mut [(Sig, Vec<u8>)], images: &[Option<SkyGrade>; LEGACY_PERIODS], shown_through: &[Option<SkyGrade>; LEGACY_PERIODS], pivot: f32, skyrim: bool) {
    let by_slot = |grades: &[Option<SkyGrade>; LEGACY_PERIODS]| LEGACY_TO_FO4_WEATHER_PERIODS.map(|period| grades[period]);
    let mut sources = by_slot(shown_through);
    if skyrim {
        // Early sunrise is half sunrise, so it shows through that grade, though FO4 still holds night's image.
        sources[EARLY_SUNRISE_SLOT] = shown_through[0];
        // The contrast pivot is a daytime scene average, which would crush a night sky to black.
        sources[LEGACY_NIGHT_PERIOD] = shown_through[LEGACY_NIGHT_PERIOD].map(|grade| SkyGrade { contrast: 1.0, ..grade });
        if let Some((_, clouds)) = subs.iter_mut().find(|(sig, _)| sig == b"PNAM") {
            let rows = clouds.len() / NAM0_ROW;
            bake_colour_rows(clouds, 0..rows, by_slot(images), Some((sources, pivot)), true);
        }
        match_skyrim_fog(subs, by_slot(images), sources, pivot);
    }
    bake_sky_dome(subs, by_slot(images), Some((sources, pivot)), skyrim);
}

fn bake_vanilla_image_sky(world: &World<'_>, source: &conv_core::plugin::Plugin) -> Vec<Rec> {
    let mut edits = Vec::new();
    for &raw in source.form_ids(b"WTHR") {
        let Some(weather) = world.map_source(world.source_key(raw)).filter(|w| world.is_target_plugin(*w)) else { continue };
        let Some(rec) = world.target_raw(weather).and_then(|raw| world.target_record(raw)) else { continue };
        let Some(imsp) = rec.subs.iter().find(|s| s.sig == *b"IMSP" && s.data.len() == 32) else { continue };
        let grades: [Option<SkyGrade>; 8] = std::array::from_fn(|slot| {
            let image = u32::from_le_bytes(imsp.data[slot * 4..slot * 4 + 4].try_into().unwrap());
            (image != 0).then(|| world.record(world.target_key(image))).flatten().and_then(|image| SkyGrade::of(&image))
        });
        let mut subs: Vec<(Sig, Vec<u8>)> = rec.subs.iter().map(|s| (s.sig, s.data.clone())).collect();
        bake_sky_dome(&mut subs, grades, None, false);
        edits.push(Rec { subs: subs.into_iter().map(|(sig, data)| Sub { sig, data }).collect(), ..rec });
    }
    edits
}

fn bake_sky_dome(subs: &mut [(Sig, Vec<u8>)], grades: [Option<SkyGrade>; 8], legacy: Option<([Option<SkyGrade>; 8], f32)>, night: bool) {
    let Some((_, nam0)) = subs.iter_mut().find(|(sig, data)| sig == b"NAM0" && data.len() == NAM0_LEN) else { return };
    bake_colour_rows(nam0, SKY_DOME_ROWS, grades, legacy, night);
}

fn bake_colour_rows(colours: &mut [u8], rows: impl IntoIterator<Item = usize>, grades: [Option<SkyGrade>; 8], legacy: Option<([Option<SkyGrade>; 8], f32)>, night: bool) {
    for row in rows {
        for (slot, _) in LEGACY_TO_FO4_WEATHER_PERIODS.iter().enumerate().filter(|(_, period)| night || **period != LEGACY_NIGHT_PERIOD) {
            let Some(grade) = grades[slot].filter(SkyGrade::bakes) else { continue };
            let colour = &mut colours[row * NAM0_ROW + slot * 4..][..3];
            let shown = [0, 1, 2].map(|c| f32::from(colour[c]) / 255.0);
            let target = match legacy {
                Some((sources, pivot)) => match sources[slot] {
                    Some(source) => source.legacy_graded(shown, pivot),
                    None => continue,
                },
                None => shown,
            };
            let baked = grade.fo4_sky_colour(target);
            for (byte, value) in colour.iter_mut().zip(baked) {
                *byte = (value * 255.0).round() as u8;
            }
        }
    }
}

/// `NAM0` row of the near fog colour, the day period's slot, and the day fog far distance and power in
/// FO4's 72-byte `FNAM`.
const FOG_NEAR_ROW: usize = 1;
const DAY_SLOT: usize = 1;
const FNAM_LEN: usize = 72;
const FNAM_DAY_FAR: usize = 4;
const FNAM_DAY_POWER: usize = 16;
const HORIZON_ROW: usize = 8;
const FAR_FOG_ROWS: [usize; 2] = [12, 18];
/// FO3/FNV load terrain LOD out to `fBlockLoadDistance`, 125000 at every quality preset; past it there is only sky.
const LEGACY_TERRAIN_DRAW_DISTANCE: f32 = 125000.0;
const FOG_MATCH_SCENE: f32 = 0.25;
const FOG_MATCH_OPACITY: f32 = 0.3;

/// FO3/FNV lerp a pixel toward the fog colour in display space. FO4 blends the same opacity into scene-linear HDR ahead of
/// the tonemap, where fog brighter than the scene shows far stronger. This factor on the fog power makes FO4's blend
/// display the source's at the match point; fog no brighter than the scene keeps its power.
fn legacy_fog_power_scale(fog: [f32; 3]) -> f32 {
    let fog = dot(fog, LEGACY_LUMA);
    if fog <= FOG_MATCH_SCENE {
        return 1.0;
    }
    let linear = |shown: f32| shown.powf(SKY_GAMMA);
    let shown = FOG_MATCH_SCENE + FOG_MATCH_OPACITY * (fog - FOG_MATCH_SCENE);
    let opacity = (linear(shown) - linear(FOG_MATCH_SCENE)) / (linear(fog) - linear(FOG_MATCH_SCENE));
    opacity.ln() / FOG_MATCH_OPACITY.ln()
}

/// FO4 draws terrain LOD past the source's draw distance, with its fog at the cap: a pale day fog paints those mountains
/// white against a darker sky. Where the day fog reaches past that distance, a far fog colour that would outshine the baked
/// horizon takes the horizon's colour. The fog pass has no SkyScale, so it is applied here.
fn fade_far_fog_into_horizon(subs: &mut [(Sig, Vec<u8>)], images: &[Option<SkyGrade>; LEGACY_PERIODS]) {
    let day_far = subs.iter().find(|(sig, data)| sig == b"FNAM" && data.len() == FNAM_LEN).map(|(_, fnam)| f32::from_le_bytes(fnam[FNAM_DAY_FAR..FNAM_DAY_FAR + 4].try_into().unwrap()));
    if !day_far.is_some_and(|far| far > LEGACY_TERRAIN_DRAW_DISTANCE) {
        return;
    }
    let Some((_, nam0)) = subs.iter_mut().find(|(sig, data)| sig == b"NAM0" && data.len() == NAM0_LEN) else { return };
    let luma = |colour: &[u8]| dot([0, 1, 2].map(|c| (f32::from(colour[c]) / 255.0).powf(SKY_GAMMA)), FO4_LUMA);
    for (slot, period) in LEGACY_TO_FO4_WEATHER_PERIODS.iter().enumerate().filter(|(_, period)| **period != LEGACY_NIGHT_PERIOD) {
        let Some(grade) = images[*period].filter(SkyGrade::bakes) else { continue };
        let horizon: [u8; 3] = nam0[HORIZON_ROW * NAM0_ROW + slot * 4..][..3].try_into().unwrap();
        let shown = horizon.map(|c| (((f32::from(c) / 255.0).powf(SKY_GAMMA) * grade.sky_scale).min(1.0).powf(1.0 / SKY_GAMMA) * 255.0).round() as u8);
        for row in FAR_FOG_ROWS {
            let fog = &mut nam0[row * NAM0_ROW + slot * 4..][..3];
            if luma(&shown) < luma(fog) {
                fog.copy_from_slice(&shown);
            }
        }
    }
}

fn match_legacy_day_fog(subs: &mut [(Sig, Vec<u8>)]) {
    let Some((_, nam0)) = subs.iter().find(|(sig, data)| sig == b"NAM0" && data.len() == NAM0_LEN) else { return };
    let colour = &nam0[FOG_NEAR_ROW * NAM0_ROW + DAY_SLOT * 4..][..3];
    let scale = legacy_fog_power_scale([0, 1, 2].map(|c| f32::from(colour[c]) / 255.0));
    let Some((_, fnam)) = subs.iter_mut().find(|(sig, data)| sig == b"FNAM" && data.len() == FNAM_LEN) else { return };
    let power = f32::from_le_bytes(fnam[FNAM_DAY_POWER..FNAM_DAY_POWER + 4].try_into().unwrap()) * scale;
    fnam[FNAM_DAY_POWER..FNAM_DAY_POWER + 4].copy_from_slice(&power.to_le_bytes());
}

const NIGHT_SLOT: usize = 3;
const FOG_ROWS: [usize; 4] = [1, 12, 17, 18];
/// Gray scene tones, dark to bright, the fog is matched on.
const DAY_FOG_TONES: &[f32] = &[0.05, 0.15, 0.3, 0.5];
const NIGHT_FOG_TONES: &[f32] = &[0.03, 0.08, 0.15, 0.3, 0.5];
/// `NAM4`: a float per `FOG_ROWS` row and period, multiplied into the fog colour before it is made linear.
const FOG_SCALES_LEN: usize = 4 * 8 * 4;
/// Units from the camera the fog is matched at, each 1.47 times the one before: 300 to 210000.
const FOG_MATCH_DISTANCES: i32 = 18;

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// FO4's fog pass: the first 1.5% of the range fades in, and past 75% the max gives way to full opacity.
fn fo4_fog_opacity(distance: f32, near: f32, [far, power, max]: [f32; 3]) -> f32 {
    let share = ((distance - near) / (far - near)).clamp(0.0, 1.0);
    share.powf(power).min(max + (1.0 - max) * ((share - 0.75) * 4.0).max(0.0)) * (share / 0.015).min(1.0)
}

/// Skyrim blends fog in display space and its contrast then cuts the haze. FO4 adds it to scene-linear HDR ahead of the
/// exposure, where the same opacities turn every shadow gray. The fog colours take the sky's bake (the fog pass has no
/// SkyScale), and far distance, power and max are refitted so FO4 shows scene tones through the fog as Skyrim does.
/// FO4 ends at full fog and Skyrim at its max, so the far colour is what Skyrim shows of a middle tone through that max: its
/// bare fog colour made the farthest mountains outshine the sky. The far distance never shrinks, or they lose their relief.
fn match_skyrim_fog(subs: &mut [(Sig, Vec<u8>)], grades: [Option<SkyGrade>; 8], sources: [Option<SkyGrade>; 8], pivot: f32) {
    let grades = grades.map(|grade| grade.map(|grade| SkyGrade { sky_scale: 1.0, ..grade }));
    let bytes = |wanted: &Sig, len: usize| subs.iter().find(|(sig, data)| sig == wanted && data.len() == len).map(|(_, data)| data.clone());
    let (Some(source_colours), Some(mut scales)) = (bytes(b"NAM0", NAM0_LEN), bytes(b"NAM4", FOG_SCALES_LEN)) else { return };
    let source_fnam = bytes(b"FNAM", FNAM_LEN);
    let mut colours = source_colours.clone();
    for (kind, row) in FOG_ROWS.into_iter().enumerate() {
        for slot in 0..8 {
            let (Some(grade), Some(source)) = (grades[slot].filter(SkyGrade::bakes), sources[slot]) else { continue };
            let at = row * NAM0_ROW + slot * 4;
            let colour = |row: usize| [0, 1, 2].map(|c| f32::from(source_colours[row * NAM0_ROW + slot * 4 + c]) / 255.0);
            let mut shown = colour(row);
            if let (1 | 3, Some(fnam)) = (kind, &source_fnam) {
                let (max_at, tones) = if slot == NIGHT_SLOT { (28, NIGHT_FOG_TONES) } else { (24, DAY_FOG_TONES) };
                let max = f32::from_le_bytes(fnam[max_at..max_at + 4].try_into().unwrap()).clamp(0.0, 1.0);
                let tone = tones.iter().sum::<f32>() / tones.len() as f32;
                shown = mix([tone; 3], mix(colour(FOG_ROWS[kind - 1]), shown, max), max);
            }
            let needed = grade.fo4_linear(source.legacy_graded(shown, pivot)).map(|c| c.powf(1.0 / SKY_GAMMA));
            let scale = needed.into_iter().fold(1.0, f32::max);
            for (byte, value) in colours[at..].iter_mut().zip(needed) {
                *byte = (value / scale * 255.0).round() as u8;
            }
            scales[(kind * 8 + slot) * 4..][..4].copy_from_slice(&scale.to_le_bytes());
        }
    }
    for (sig, data) in subs.iter_mut() {
        match &*sig {
            b"NAM0" => data.clone_from(&colours),
            b"NAM4" => data.clone_from(&scales),
            _ => {}
        }
    }
    let Some((_, fnam)) = subs.iter_mut().find(|(sig, data)| sig == b"FNAM" && data.len() == FNAM_LEN) else { return };
    for (slot, near_at, power_at, max_at, tones) in [(DAY_SLOT, 0, 16, 24, DAY_FOG_TONES), (NIGHT_SLOT, 8, 20, 28, NIGHT_FOG_TONES)] {
        let (Some(grade), Some(source)) = (grades[slot].filter(SkyGrade::bakes), sources[slot]) else { continue };
        let [near, far, power, max] = [near_at, near_at + 4, power_at, max_at].map(|at| f32::from_le_bytes(fnam[at..at + 4].try_into().unwrap()));
        if far <= near || power <= 0.0 {
            continue;
        }
        let colour = |rows: &[u8], row: usize| [0, 1, 2].map(|c| f32::from(rows[row * NAM0_ROW + slot * 4 + c]) / 255.0);
        let [source_near, source_far] = [0, 1].map(|i| colour(&source_colours, FOG_ROWS[i]));
        let [fog_near, fog_far] = [0, 1].map(|i| {
            let scale = f32::from_le_bytes(scales[(i * 8 + slot) * 4..][..4].try_into().unwrap());
            colour(&colours, FOG_ROWS[i]).map(|c| (c * scale).powf(SKY_GAMMA))
        });
        let mut samples = Vec::new();
        for distance in (0..FOG_MATCH_DISTANCES).map(|step| 300.0 * 1.47f32.powi(step)) {
            let opacity = ((distance - near) / (far - near)).clamp(0.0, 1.0).powf(power).min(max);
            let source_fog = mix(source_near, source_far, opacity);
            for &tone in tones {
                let shown = source.legacy_graded(mix([tone; 3], source_fog, opacity), pivot);
                samples.push((distance, grade.fo4_linear(source.legacy_graded([tone; 3], pivot)), shown));
            }
        }
        let error = |curve: [f32; 3]| -> f32 {
            samples
                .iter()
                .map(|(distance, scene, wanted)| {
                    let opacity = fo4_fog_opacity(*distance, near, curve);
                    let shown = grade.fo4_displayed(mix(*scene, mix(fog_near, fog_far, opacity), opacity));
                    shown.iter().zip(wanted).map(|(a, b)| (a - b).powi(2)).sum::<f32>()
                })
                .sum()
        };
        let closest = |curves: &mut dyn Iterator<Item = [f32; 3]>| curves.map(|curve| (error(curve), curve)).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        let grid = (0..8 * 10 * 6).map(|i| [near + (far - near) * 1.35f32.powi(i / 60), 0.15 * 1.33f32.powi(i / 6 % 10), 0.5 + 0.1 * (i % 6) as f32]);
        let mut best = closest(&mut { grid });
        for (scale, step) in [(1.1f32, 0.04f32), (1.03, 0.01), (1.01, 0.003)] {
            loop {
                let [fitted_far, power, max] = best.1;
                let around = (0..27).map(|i| [i / 9, i / 3 % 3, i % 3].map(|n| n - 1));
                let next = closest(&mut around.map(|[f, p, m]| [far.max(near + (fitted_far - near) * scale.powi(f)), power * scale.powi(p), (max + step * m as f32).clamp(0.5, 1.0)]));
                if next.0 >= best.0 {
                    break;
                }
                best = next;
            }
        }
        for (at, value) in [near_at + 4, power_at, max_at].into_iter().zip(best.1) {
            fnam[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
}

pub fn set_weather_image_space(subs: &mut Vec<(Sig, Vec<u8>)>, images: [u32; LEGACY_PERIODS]) -> bool {
    if subs.iter().any(|(sig, data)| sig == b"IMSP" && data.iter().any(|b| *b != 0)) {
        return false;
    }
    subs.retain(|(sig, _)| sig != b"IMSP");
    let at = subs.iter().position(|(sig, _)| AFTER_IMSP.contains(&sig)).unwrap_or(subs.len());
    subs.insert(at, (*b"IMSP", LEGACY_TO_FO4_WEATHER_PERIODS.iter().flat_map(|p| images[*p].to_le_bytes()).collect()));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use std::sync::Arc;

    fn run_legacy(conflict: bool) -> (Report, Option<Rec>) {
        let rec = |sig: &Sig, form_id: u32, subs: Vec<(&Sig, Vec<u8>)>| Rec {
            sig: *sig,
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let mut source = Vec::new();
        for (world, image) in [(0x800, 0x803), (0x804, if conflict { 0x805 } else { 0x803 })] {
            source.push(rec(b"WRLD", world, vec![(b"CNAM", id(0x801)), (b"INAM", id(image))]));
        }
        source.push(rec(b"CLMT", 0x801, vec![(b"WLST", [0x802_u32, 100, 0].into_iter().flat_map(u32::to_le_bytes).collect())]));
        let source = Plugin::from_records("FalloutNV.esm", &[], &source).unwrap();
        let target = Plugin::from_records("FNV_FO3_Output.esm", &["Fallout4.esm"], &[rec(b"WTHR", 0x0100_0802, vec![])]).unwrap();
        let map = [0x800, 0x803, 0x804, 0x805, 0x802]
            .map(|local| (("FalloutNV.esm".to_string(), local), ("FNV_FO3_Output.esm".to_string(), local)))
            .to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        let report = (PROJECT_WEATHER_IMAGE_SPACES.build)(&run).unwrap().unwrap().run(&mut world);
        (report, world.into_output().changed.pop())
    }

    #[test]
    fn worldspace_image_space_reaches_climate_weather_with_target_master_index() {
        let (report, changed) = run_legacy(false);
        assert_eq!((report.total_changed(), report.rules[0].warnings.len()), (1, 0));
        let imsp = changed.unwrap().subs.into_iter().find(|s| s.sig == *b"IMSP").unwrap();
        assert_eq!(imsp.data, 0x0100_0803_u32.to_le_bytes().repeat(8));

        let (report, changed) = run_legacy(true);
        assert_eq!((report.total_changed(), report.rules[0].warnings.len()), (1, 0));
        let imsp = changed.unwrap().subs.into_iter().find(|s| s.sig == *b"IMSP").unwrap();
        assert_eq!(imsp.data, 0x0100_0803_u32.to_le_bytes().repeat(8), "a tie takes the lower image space id");
    }

    #[test]
    fn shared_weather_takes_the_image_space_that_reaches_it_most() {
        let rec = |sig: &Sig, form_id: u32, subs: Vec<(&Sig, Vec<u8>)>| Rec {
            sig: *sig,
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let row = || [0x802_u32, 100, 0].into_iter().flat_map(u32::to_le_bytes).collect::<Vec<u8>>();
        let source = vec![
            rec(b"WRLD", 0x800, vec![(b"CNAM", id(0x801)), (b"INAM", id(0x805))]),
            rec(b"WRLD", 0x804, vec![(b"CNAM", id(0x801)), (b"INAM", id(0x803))]),
            rec(b"CLMT", 0x801, vec![(b"WLST", row())]),
            rec(b"REGN", 0x806, vec![(b"WNAM", id(0x800)), (b"RDWT", row())]),
        ];
        let source = Plugin::from_records("FalloutNV.esm", &[], &source).unwrap();
        let target = Plugin::from_records("FNV_FO3_Output.esm", &["Fallout4.esm"], &[rec(b"WTHR", 0x0100_0802, vec![])]).unwrap();
        let map = [0x800, 0x803, 0x804, 0x805, 0x802]
            .map(|local| (("FalloutNV.esm".to_string(), local), ("FNV_FO3_Output.esm".to_string(), local)))
            .to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        (PROJECT_WEATHER_IMAGE_SPACES.build)(&run).unwrap().unwrap().run(&mut world);
        let imsp = world.into_output().changed.pop().unwrap().subs.into_iter().find(|s| s.sig == *b"IMSP").unwrap();
        assert_eq!(imsp.data, 0x0100_0805_u32.to_le_bytes().repeat(8), "the region's world outweighs the other climate user");
    }

    #[test]
    fn script_forced_weather_gets_the_world_image_space_instead_of_the_zero_sky_scale_default() {
        let rec = |sig: &Sig, form_id: u32, subs: Vec<(Sig, Vec<u8>)>| Rec {
            sig: *sig,
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let source = vec![
            rec(b"WRLD", 0xDA726, vec![(*b"CNAM", id(0x88097)), (*b"INAM", id(0x803))]),
            rec(b"CLMT", 0x88097, vec![]),
            rec(b"REGN", 0x123CE3, vec![(*b"WNAM", id(0xDA726)), (*b"RDWT", [0x1237D7_u32, 100, 0].into_iter().flat_map(u32::to_le_bytes).collect())]),
            rec(b"WTHR", 0x1237D7, vec![]),
            rec(b"WTHR", 0x11E6E2, vec![]),
        ];
        let source = Plugin::from_records("FalloutNV.esm", &[], &source).unwrap();
        let image = rec(b"IMGS", 0x0100_0803, vec![
            (*b"EDID", b"Base\0".to_vec()),
            (*b"HNAM", float_bytes(&[2.0, 0.02, 0.33, 0.1, 5.0, 1.0, 1.0, 1.0, 0.18])),
            (*b"CNAM", float_bytes(&[1.1, 1.0, 1.1])),
            (*b"TNAM", float_bytes(&[0.0, 1.0, 1.0, 1.0])),
        ]);
        let null_imsp = vec![(*b"IMSP", vec![0; 32])];
        let target = Plugin::from_records("FNV_FO3_Output.esm", &["Fallout4.esm"], &[
            rec(b"WTHR", 0x0100_1237, null_imsp.clone()),
            rec(b"WTHR", 0x0100_11E6, null_imsp),
            image,
        ]).unwrap();
        let map = [(0xDA726, 0xDA726), (0x803, 0x803), (0x1237D7, 0x1237), (0x11E6E2, 0x11E6)]
            .map(|(from, to)| (("FalloutNV.esm".to_string(), from), ("FNV_FO3_Output.esm".to_string(), to)))
            .to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        (PROJECT_WEATHER_IMAGE_SPACES.build)(&run).unwrap().unwrap().run(&mut world);
        let windy = world.target_record(0x0100_11E6).unwrap();
        let imsp = &windy.subs.iter().find(|s| s.sig == *b"IMSP").unwrap().data;
        let day = u32::from_le_bytes(imsp[4..8].try_into().unwrap());
        assert_ne!(day, 0, "null falls back to DefaultImageSpace (sky scale 0)");
        let hnam = floats(&world.target_record(day).unwrap().subs.iter().find(|s| s.sig == *b"HNAM").unwrap().data);
        assert_eq!((hnam[5], hnam[4], hnam[7]), (1.6, 3.25, 2.4), "FO4 day exposure and sky scale");
    }

    /// `SkyrimClear` names `ISSkyrimClearDAWN/DAY/DUSK/NIGHT`, whose Skyrim HDR carries a sky scale of 0 to 0.05
    /// (Update.esm): FO4 multiplies its sky by that.
    #[test]
    fn skyrim_weather_images_take_fo4_exterior_units_per_period() {
        let rec = |sig: &Sig, form_id: u32, subs: Vec<(Sig, Vec<u8>)>| Rec {
            sig: *sig, form_id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let image = |form_id: u32, name: &str, sky: f32| rec(b"IMGS", form_id, vec![
            (*b"EDID", format!("{name}\0").into_bytes()),
            (*b"HNAM", float_bytes(&[45.0, 0.02, 0.8, 4.0, 10.0, 0.5, 2.8, sky, 0.18])),
            (*b"CNAM", float_bytes(&[1.5, 1.135, 1.4])),
            (*b"TNAM", float_bytes(&[0.42, 0.894, 0.839, 0.773])),
        ]);
        let imsp = [0x0100_0900u32, 0x0100_0901, 0x0100_0902, 0x0100_0903].map(u32::to_le_bytes);
        let imsp = LEGACY_TO_FO4_WEATHER_PERIODS.iter().flat_map(|p| imsp[*p]).collect();
        let source = Plugin::from_records("Skyrim.esm", &[], &[rec(b"WTHR", 0x81A, vec![])]).unwrap();
        let target = Plugin::from_records("Skyrim_Output.esm", &["Fallout4.esm"], &[
            rec(b"WTHR", 0x0100_081A, vec![(*b"EDID", b"SkyrimClear\0".to_vec()), (*b"IMSP", imsp), (*b"DALC", vec![0; 32])]),
            image(0x0100_0900, "ISSkyrimClearDAWN", 0.0),
            image(0x0100_0901, "ISSkyrimClearDAY", 0.05),
            image(0x0100_0902, "ISSkyrimClearDUSK", 0.0),
            image(0x0100_0903, "ISSkyrimClearNIGHT", 0.02),
        ]).unwrap();
        let map = vec![(("Skyrim.esm".to_string(), 0x81A), ("Skyrim_Output.esm".to_string(), 0x81A))];
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "skyrimse", target_game: "fo4", ..Default::default() };
        let report = (PROJECT_WEATHER_IMAGE_SPACES.build)(&run).unwrap().unwrap().run(&mut world);
        assert_eq!(report.total_changed(), 1);
        let weather = world.target_record(0x0100_081A).unwrap();
        assert_eq!(weather.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"IMSP", *b"DALC"]);
        let imsp = &weather.subs[1].data;
        let slot = |i: usize| u32::from_le_bytes(imsp[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!([slot(4), slot(5), slot(6), slot(7)], [slot(3), slot(0), slot(1), slot(2)]);
        for (period, name, speed, units) in [(0, "ISSkyrimClearDAWN_Sunrise", 5.0, [1.9, 1.0, 1.0, 3.5]), (1, "ISSkyrimClearDAY_Day", 3.0, [3.25, 1.6, 4.5, 2.4]), (3, "ISSkyrimClearNIGHT_Night", 3.0, [4.5, 1.0, 1.0, 3.0])] {
            let copy = world.target_record(slot(period)).unwrap();
            assert_eq!(editor_id(&copy), name);
            let hdr = floats(&copy.subs.iter().find(|s| s.sig == *b"HNAM").unwrap().data);
            assert_eq!(hdr[4..8], units, "{name}: FO4 exposure, sunlight and sky units");
            assert_eq!([hdr[0], hdr[2], hdr[3]], [speed, 0.5, 0.2], "{name}: FO4 adaptation speed and bloom, not Skyrim's 45 and 4.0");
            assert_eq!(floats(&copy.subs.iter().find(|s| s.sig == *b"CNAM").unwrap().data), [1.5, 1.135, 1.4], "Skyrim's grade stays");
        }
        let day = world.target_record(0x0100_0901).unwrap();
        assert_eq!(floats(&day.subs.iter().find(|s| s.sig == *b"HNAM").unwrap().data)[7], 0.05, "the source image is left to its other users");
    }

    #[test]
    fn exterior_cells_leave_their_image_space_to_the_weather() {
        let cell = |form_id: u32, flags: u8| Rec {
            sig: *b"CELL",
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: vec![Sub { sig: *b"DATA", data: vec![flags, 0] }, Sub { sig: *b"XCIM", data: 0x0100_0805_u32.to_le_bytes().to_vec() }],
        };
        let source = Plugin::from_records("Fallout3.esm", &[], &[]).unwrap();
        let target = Plugin::from_records("FNV_FO3_Output.esm", &["Fallout4.esm"], &[cell(0x0100_0810, 0x02), cell(0x0100_0811, 0x01)]).unwrap();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable::default());
        let run = RunContext { source_game: "fo3", target_game: "fo4", ..Default::default() };
        (PROJECT_WEATHER_IMAGE_SPACES.build)(&run).unwrap().unwrap().run(&mut world);
        let has_image = |cell: u32| world.target_record(cell).unwrap().subs.iter().any(|s| s.sig == *b"XCIM");
        assert_eq!([has_image(0x0100_0810), has_image(0x0100_0811)], [false, true], "an interior keeps its image space");
    }

    #[test]
    fn region_weather_gets_a_graded_copy_of_the_world_image_space_per_period() {
        let rec = |sig: &Sig, form_id: u32, subs: Vec<(Sig, Vec<u8>)>| Rec {
            sig: *sig,
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let imad = rec(b"IMAD", 0x806, vec![
            (*b"EDID", b"DayGrade\0".to_vec()),
            (*b"TNAM", float_bytes(&[0.0, 1.0, 0.75, 0.05, 0.4, 1.0, 0.0, 0.0, 1.0, 1.0])),
            ([0x11, b'I', b'A', b'D'], float_bytes(&[0.0, 1.5, 1.0, 9.0])),
            ([0x53, b'I', b'A', b'D'], float_bytes(&[0.0, 0.25, 1.0, 9.0])),
            ([0x07, b'I', b'A', b'D'], float_bytes(&[0.0, 0.0, 1.0, 1.0])),
            ([0x47, b'I', b'A', b'D'], float_bytes(&[0.0, 0.55, 1.0, 0.0])),
            ([0x06, b'I', b'A', b'D'], float_bytes(&[0.0, 0.0, 1.0, 1.0])),
            ([0x46, b'I', b'A', b'D'], float_bytes(&[0.0, 1.4, 1.0, 0.0])),
        ]);
        let source = vec![
            rec(b"WRLD", 0x800, vec![(*b"CNAM", id(0x801)), (*b"INAM", id(0x803))]),
            rec(b"CLMT", 0x801, vec![]),
            rec(b"REGN", 0x805, vec![(*b"WNAM", id(0x800)), (*b"RDWT", [0x802_u32, 100, 0].into_iter().flat_map(u32::to_le_bytes).collect())]),
            rec(b"WTHR", 0x802, vec![([1, b'I', b'A', b'D'], id(0x806))]),
            imad,
        ];
        let source = Plugin::from_records("FalloutNV.esm", &[], &source).unwrap();
        let image = rec(b"IMGS", 0x0100_0803, vec![
            (*b"EDID", b"Base\0".to_vec()),
            (*b"HNAM", float_bytes(&[5.0, 0.02, 0.33, 0.1, 10.0, 0.5, 1.1, 1.0, 0.18])),
            (*b"CNAM", float_bytes(&[1.1, 1.0, 1.1])),
            (*b"TNAM", float_bytes(&[0.33, 0.98, 0.57, 0.0])),
        ]);
        let target = Plugin::from_records("FNV_FO3_Output.esm", &["Fallout4.esm"], &[rec(b"WTHR", 0x0100_0802, vec![]), image]).unwrap();
        let map = [0x800, 0x803, 0x802].map(|local| (("FalloutNV.esm".to_string(), local), ("FNV_FO3_Output.esm".to_string(), local))).to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        let report = (PROJECT_WEATHER_IMAGE_SPACES.build)(&run).unwrap().unwrap().run(&mut world);
        assert_eq!(report.total_changed(), 1);
        let weather = world.target_record(0x0100_0802).unwrap();
        let imsp = weather.subs.iter().find(|s| s.sig == *b"IMSP").unwrap().data.clone();
        let slot = |i: usize| u32::from_le_bytes(imsp[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(slot(6), slot(1), "FO4's early sunset shares the legacy day image");
        let (day, sunset) = (world.target_record(slot(1)).unwrap(), world.target_record(slot(2)).unwrap());
        let field = |r: &Rec, sig: &Sig| floats(&r.subs.iter().find(|s| s.sig == *sig).unwrap().data);
        assert_eq!(editor_id(&day), "Base_DayGrade_Day");
        let hdr = field(&day, b"HNAM");
        assert_eq!((hdr[5], hdr[4], hdr[6], hdr[7]), (1.6, 3.25, 4.5, 2.4), "FO4 day exposure, sunlight and sky units");
        assert!((hdr[2] - 0.55).abs() < 1e-6 && (hdr[3] - 0.2 * 1.4).abs() < 1e-6, "legacy bloom clamp and scale: {hdr:?}");
        let cinematic = field(&day, b"CNAM");
        assert!((cinematic[0] - 1.1 * 1.5).abs() < 1e-5 && (cinematic[2] - (1.1 + 0.25)).abs() < 1e-5, "first IMAD key as base x mult + add: {cinematic:?}");
        assert_eq!(field(&day, b"TNAM"), [0.4, 1.0, 0.75, 0.05]);
        assert_eq!(editor_id(&sunset), "Base_Sunset", "a period with no IMAD gets FO4's units only");
        assert_eq!(field(&sunset, b"TNAM"), [0.33, 0.98, 0.57, 0.0]);
        assert_eq!(field(&sunset, b"HNAM")[2..8], [0.33, 0.1, 2.0, 1.0, 1.5, 2.5], "base bloom, FO4 sunset units");
    }

    fn goodsprings_day() -> SkyGrade {
        SkyGrade {
            tonemap_e: 0.02,
            exposure: 1.6,
            sky_scale: 1.0,
            middle_gray: 0.18,
            saturation: 1.1,
            brightness: 1.0,
            contrast: 1.1,
            tint_amount: 0.392,
            tint: [1.0, 0.737, 0.051],
        }
    }

    fn fo4_displays(grade: &SkyGrade, colour: [f32; 3]) -> [f32; 3] {
        grade.fo4_displayed(colour.map(|c| c.powf(SKY_GAMMA) * grade.sky_scale))
    }

    #[test]
    fn baked_sky_displays_the_legacy_grade_in_fo4() {
        let grades = [
            goodsprings_day(),
            SkyGrade { sky_scale: 0.55, saturation: 0.875, brightness: 1.0, contrast: 1.02, tint_amount: 0.314, tint: [1.0, 0.647, 0.169], ..goodsprings_day() },
        ];
        for grade in grades {
            for colour in [[50.0, 71.0, 135.0], [43.0, 100.0, 128.0], [92.0, 115.0, 148.0]] {
                let source = colour.map(|c: f32| c / 255.0);
                let target = grade.legacy_graded(source, LEGACY_CONTRAST_PIVOT);
                let shown = fo4_displays(&grade, grade.fo4_sky_colour(target));
                for (shown, target) in shown.iter().zip(target) {
                    assert!((shown - target).abs() < 2.0 / 255.0, "{shown} vs {target}");
                }
                assert!(target[2] - target[0] < source[2] - source[0], "the grade pulls a blue sky toward its tint");
            }
        }
    }

    fn skyrim_clear_tundra_day() -> SkyGrade {
        SkyGrade { saturation: 2.0, brightness: 1.18, contrast: 1.5, tint_amount: 0.625, tint: [0.835, 0.753, 0.690], ..goodsprings_day() }
    }

    #[test]
    fn the_skyrim_model_reproduces_the_whiterun_screenshot() {
        let horizon = [89.0, 156.0, 192.0].map(|c: f32| c / 255.0);
        let off = |pivot: f32| skyrim_clear_tundra_day().legacy_graded(horizon, pivot).iter().zip([138.0, 206.0, 254.0]).map(|(model, measured)| (model * 255.0 - measured).abs()).fold(0.0_f32, f32::max);
        assert!(off(SKYRIM_CONTRAST_PIVOT) < 12.0, "{}", off(SKYRIM_CONTRAST_PIVOT));
        assert!(off(LEGACY_CONTRAST_PIVOT) > 30.0);
    }

    #[test]
    fn skyrim_sky_is_baked_through_its_source_grade() {
        let rec = |sig: &Sig, form_id: u32, subs: Vec<(Sig, Vec<u8>)>| Rec {
            sig: *sig, form_id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let source_grade = skyrim_clear_tundra_day();
        let image = |form_id: u32, hdr: [f32; 9], brightness: f32, contrast: f32| rec(b"IMGS", form_id, vec![
            (*b"EDID", b"ISSkyrimClearDAY_TU\0".to_vec()),
            (*b"HNAM", float_bytes(&hdr)),
            (*b"CNAM", float_bytes(&[source_grade.saturation, brightness, contrast])),
            (*b"TNAM", float_bytes(&[source_grade.tint_amount, source_grade.tint[0], source_grade.tint[1], source_grade.tint[2]])),
        ]);
        let sky = [[14u8, 84, 144], [31, 98, 148], [89, 156, 192]];
        let mut nam0 = vec![0u8; NAM0_LEN];
        for (row, colour) in SKY_DOME_ROWS.iter().zip(sky) {
            nam0[row * NAM0_ROW + DAY_SLOT * 4..][..3].copy_from_slice(&colour);
        }
        let source = Plugin::from_records("Skyrim.esm", &[], &[
            rec(b"WTHR", 0x10A240, vec![(*b"IMSP", [0x10A202u32; LEGACY_PERIODS].into_iter().flat_map(u32::to_le_bytes).collect())]),
            image(0x10A202, [45.0, 7.0, 0.75, 3.25, 0.615, 0.975, 3.0, 0.1, 5.0], source_grade.brightness, source_grade.contrast),
        ]).unwrap();
        let target = Plugin::from_records("Skyrim_Output.esm", &["Fallout4.esm"], &[
            rec(b"WTHR", 0x010A_A240, vec![(*b"NAM0", nam0), (*b"IMSP", [0x0100_0900u32; 8].into_iter().flat_map(u32::to_le_bytes).collect())]),
            image(0x0100_0900, [10.0, 0.02, 0.33, 0.1, 10.0, 0.5, 3.0, 0.1, 0.18], source_grade.brightness.powf(SKY_GAMMA), 1.0),
        ]).unwrap();
        let map = vec![(("Skyrim.esm".to_string(), 0x10A240), ("Skyrim_Output.esm".to_string(), 0x0AA240))];
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "skyrimse", target_game: "fo4", ..Default::default() };
        (PROJECT_WEATHER_IMAGE_SPACES.build)(&run).unwrap().unwrap().run(&mut world);
        let weather = world.target_record(0x010A_A240).unwrap();
        let subrecord = |sig: &Sig| weather.subs.iter().find(|s| s.sig == *sig).unwrap().data.clone();
        let day_image = u32::from_le_bytes(subrecord(b"IMSP")[DAY_SLOT * 4..DAY_SLOT * 4 + 4].try_into().unwrap());
        let fo4_grade = SkyGrade::of(&world.target_record(day_image).unwrap()).unwrap();
        assert_eq!([fo4_grade.exposure, fo4_grade.contrast], [1.6, 1.0]);
        let nam0 = subrecord(b"NAM0");
        for (row, colour) in SKY_DOME_ROWS.iter().zip(sky) {
            let baked = [0, 1, 2].map(|c| f32::from(nam0[row * NAM0_ROW + DAY_SLOT * 4 + c]) / 255.0);
            let target = source_grade.legacy_graded(colour.map(|c| f32::from(c) / 255.0), SKYRIM_CONTRAST_PIVOT);
            for ((shown, target), baked) in fo4_displays(&fo4_grade, baked).iter().zip(target).zip(baked) {
                // Without contrast FO4's tint holds the deep blues' red above Skyrim's: the bake bottoms out at 0.
                let floor = baked == 0.0 && *shown > target;
                assert!((shown - target).abs() < 3.0 / 255.0 || floor, "row {row}: {shown} vs {target}");
            }
        }
    }

    #[test]
    fn oblivion_sky_is_baked_against_its_vanilla_image_spaces() {
        let rec = |sig: &Sig, form_id: u32, subs: Vec<(Sig, Vec<u8>)>| Rec {
            sig: *sig, form_id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let day = goodsprings_day();
        let image = rec(b"IMGS", 0x21_6A9C, vec![
            (*b"HNAM", float_bytes(&[5.0, day.tonemap_e, 0.33, 0.1, 3.25, day.exposure, 4.5, day.sky_scale, day.middle_gray])),
            (*b"CNAM", float_bytes(&[day.saturation, day.brightness, day.contrast])),
            (*b"TNAM", float_bytes(&[day.tint_amount, day.tint[0], day.tint[1], day.tint[2]])),
        ]);
        let master = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[image]).unwrap());
        let mut nam0 = vec![0u8; NAM0_LEN];
        nam0[4..8].copy_from_slice(&[0x32, 0x3A, 0x43, 0]);
        nam0[12..16].copy_from_slice(&[0x0C, 0x10, 0x14, 0]);
        let imsp = [0u32, 0x0021_6A9C, 0, 0, 0, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes).collect();
        let source = Plugin::from_records("Oblivion.esm", &[], &[rec(b"WTHR", 0x038EF2, vec![])]).unwrap();
        let target = Plugin::from_records("Oblivion_Output.esm", &["Fallout4.esm"], &[rec(b"WTHR", 0x0103_8EF2, vec![(*b"NAM0", nam0), (*b"IMSP", imsp)])]).unwrap();
        let map = vec![(("Oblivion.esm".to_string(), 0x038EF2), ("Oblivion_Output.esm".to_string(), 0x038EF2))];
        let mut world = World::new(target, vec![master], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "oblivion", target_game: "fo4", ..Default::default() };
        let report = (PROJECT_WEATHER_IMAGE_SPACES.build)(&run).unwrap().unwrap().run(&mut world);
        assert_eq!(report.total_changed(), 1);
        let baked = world.target_record(0x0103_8EF2).unwrap().subs.into_iter().find(|s| s.sig == *b"NAM0").unwrap().data;
        assert_ne!(&baked[4..7], &[0x32, 0x3A, 0x43]);
        let shown = fo4_displays(&day, [0, 1, 2].map(|c| f32::from(baked[4 + c]) / 255.0));
        for (shown, authored) in shown.iter().zip([0x32u8, 0x3A, 0x43]) {
            assert!((shown * 255.0 - f32::from(authored)).abs() < 2.0, "{shown}");
        }
        assert_eq!(&baked[12..15], &[0x0C, 0x10, 0x14], "night is not baked");
    }

    #[test]
    fn only_the_sky_dome_rows_are_baked() {
        let mut subs = vec![(*b"NAM0", (0..NAM0_LEN).map(|i| (i % 128 + 40) as u8).collect::<Vec<u8>>())];
        let original = subs[0].1.clone();
        let grades = [Some(goodsprings_day()); LEGACY_PERIODS];
        bake_legacy_sky_grade(&mut subs, &grades, &grades, LEGACY_CONTRAST_PIVOT, false);
        for row in 0..NAM0_LEN / NAM0_ROW {
            let same = subs[0].1[row * NAM0_ROW..(row + 1) * NAM0_ROW] == original[row * NAM0_ROW..(row + 1) * NAM0_ROW];
            assert_eq!(same, !SKY_DOME_ROWS.contains(&row), "row {row}");
        }
        let alpha_kept = (0..8).all(|slot| subs[0].1[slot * 4 + 3] == original[slot * 4 + 3]);
        assert!(alpha_kept);
        for slot in [3, 4] {
            assert_eq!(subs[0].1[slot * 4..slot * 4 + 3], original[slot * 4..slot * 4 + 3], "night keeps its authored colour");
        }

        let mut subs = vec![(*b"NAM0", original.clone())];
        bake_legacy_sky_grade(&mut subs, &[None; LEGACY_PERIODS], &[None; LEGACY_PERIODS], LEGACY_CONTRAST_PIVOT, false);
        assert_eq!(subs[0].1, original, "a period with no graded image keeps its colour");
    }

    /// SkyrimCloudy's cloud layer 8, horizon ring 28 and lower sky over dawn, through Update.esm's ISSkyrimCloudyDAWN/NIGHT.
    #[test]
    fn skyrim_clouds_display_the_source_grade_through_night_and_dawn() {
        let fo4 = |sky_scale: f32, saturation: f32, brightness: f32, tint_amount: f32, tint: [f32; 3]| Some(SkyGrade {
            tonemap_e: 0.02, exposure: 1.0, sky_scale, middle_gray: 0.18, saturation, brightness, contrast: 1.0, tint_amount, tint,
        });
        let sunrise = fo4(3.5, 2.0, 1.4935, 0.545, [0.745, 0.753, 0.8235]);
        let night = fo4(3.0, 1.6, 1.2333, 0.785, [0.639, 0.686, 0.714]);
        let source_sunrise = sunrise.map(|grade| SkyGrade { brightness: 1.2, contrast: 1.5, ..grade });
        let images = [sunrise, None, None, night];
        let source_night = night.map(|grade| SkyGrade { brightness: 1.1, contrast: 1.6, ..grade });
        let sources = [source_sunrise, None, None, source_night];
        let night_target = source_night.map(|grade| SkyGrade { contrast: 1.0, ..grade });
        for authored in [[[146u8, 152, 146], [28, 63, 74]], [[51, 69, 72], [12, 37, 48]]] {
            let [dawn, dark] = authored;
            let early: [u8; 3] = std::array::from_fn(|c| ((u16::from(dawn[c]) + u16::from(dark[c])) / 2) as u8);
            let mut clouds = vec![0u8; 32 * NAM0_ROW];
            for (slot, colour) in [(0, dawn), (3, dark), (EARLY_SUNRISE_SLOT, early)] {
                clouds[28 * NAM0_ROW + slot * 4..][..3].copy_from_slice(&colour);
            }
            let baked = |skyrim: bool| {
                let mut subs = vec![(*b"PNAM", clouds.clone())];
                bake_legacy_sky_grade(&mut subs, &images, &sources, SKYRIM_CONTRAST_PIVOT, skyrim);
                subs.remove(0).1
            };
            assert_eq!(baked(false), clouds, "the other pairs' clouds stay");
            let baked = baked(true);
            let at = |slot: usize| -> [u8; 3] { baked[28 * NAM0_ROW + slot * 4..][..3].try_into().unwrap() };
            for (slot, colour, image, source) in [(0, dawn, sunrise, source_sunrise), (LEGACY_NIGHT_PERIOD, dark, night, night_target), (EARLY_SUNRISE_SLOT, early, night, source_sunrise)] {
                let target = source.unwrap().legacy_graded(colour.map(|c| f32::from(c) / 255.0), SKYRIM_CONTRAST_PIVOT);
                let shown = fo4_displays(&image.unwrap(), at(slot).map(|c| f32::from(c) / 255.0));
                for ((shown, target), byte) in shown.iter().zip(target).zip(at(slot)) {
                    assert!((shown - target).abs() < 4.0 / 255.0 || (byte == 0 && *shown > target), "slot {slot}: {shown} vs {target}");
                }
            }
        }
    }

    /// SkyrimClear's and SkyrimStormSnow's day and night fog through their own image spaces (Update.esm).
    #[test]
    fn skyrim_fog_displays_as_in_skyrim() {
        type Fog = ([u8; 3], [u8; 3], [f32; 5]);
        let grade = |exposure: f32, sky_scale: f32, saturation: f32, brightness: f32, contrast: f32, tint_amount: f32, tint: [f32; 3]| {
            let source = SkyGrade { tonemap_e: 0.02, exposure, sky_scale, middle_gray: 0.18, saturation, brightness, contrast, tint_amount, tint };
            (source, SkyGrade { brightness: brightness.powf(SKY_GAMMA), contrast: 1.0, ..source })
        };
        let clear = ([35, 98, 124], [116, 168, 203], [0.0, 80000.0, 0.4, 0.85, 4000.0]);
        let clear_night = ([24, 45, 61], [8, 28, 33], [0.0, 40000.0, 0.4, 0.85, 2000.0]);
        let storm = ([26, 51, 72], [70, 88, 96], [0.0, 20000.0, 0.3, 0.95, 1000.0]);
        let storm_night = ([38, 37, 32], [39, 49, 53], [0.0, 20000.0, 0.2, 0.95, 1000.0]);
        let run = |day: Fog, night: Fog, (day_source, day_fo4): (SkyGrade, SkyGrade), (night_source, night_fo4): (SkyGrade, SkyGrade)| {
            let mut nam0 = vec![0u8; NAM0_LEN];
            let mut fnam = vec![0f32; FNAM_LEN / 4];
            for (slot, at, (near, far, [near_distance, far_distance, power, max, _])) in [(DAY_SLOT, 0, day), (NIGHT_SLOT, 1, night)] {
                for (row, colour) in FOG_ROWS.iter().zip([near, far, near, far]) {
                    nam0[row * NAM0_ROW + slot * 4..][..3].copy_from_slice(&colour);
                }
                (fnam[at * 2], fnam[at * 2 + 1], fnam[4 + at], fnam[6 + at]) = (near_distance, far_distance, power, max);
            }
            let mut subs = vec![(*b"NAM0", nam0), (*b"FNAM", float_bytes(&fnam)), (*b"NAM4", float_bytes(&[1.0; 32]))];
            bake_legacy_sky_grade(&mut subs, &[None, Some(day_fo4), None, Some(night_fo4)], &[None, Some(day_source), None, Some(night_source)], SKYRIM_CONTRAST_PIVOT, true);
            let fitted = floats(&subs[1].1);
            for (slot, at, (near, far, [near_distance, far_distance, power, max, close]), source, fo4) in
                [(DAY_SLOT, 0, day, day_source, day_fo4), (NIGHT_SLOT, 1, night, SkyGrade { contrast: 1.0, ..night_source }, night_fo4)]
            {
                let encoded = |colour: [u8; 3]| colour.map(|c| f32::from(c) / 255.0);
                let scales = floats(&subs[2].1);
                let linear = |kind: usize| encoded(subs[0].1[FOG_ROWS[kind] * NAM0_ROW + slot * 4..][..3].try_into().unwrap()).map(|c| (c * scales[kind * 8 + slot]).powf(SKY_GAMMA));
                let far_shown = fo4.fo4_displayed(linear(1));
                let middle_tone = if slot == NIGHT_SLOT { 0.212 } else { 0.25 };
                let far_wanted = source.legacy_graded(mix([middle_tone; 3], mix(encoded(near), encoded(far), max), max), SKYRIM_CONTRAST_PIVOT);
                assert!(far_shown.iter().zip(far_wanted).all(|(a, b)| (a - b).abs() < 0.02), "slot {slot}: the farthest view shows {far_shown:?}, Skyrim {far_wanted:?}");
                assert!(fitted[at * 2 + 1] >= far_distance, "slot {slot}: the fog closes nearer than Skyrim's: {fitted:?}");
                let source_linear = [near, far].map(|colour| encoded(colour).map(|c| c.powf(SKY_GAMMA)));
                let (mut fitted_off, mut source_off) = (0.0, 0.0);
                for distance in [close, far_distance * 0.2, far_distance * 0.5, far_distance * 0.9] {
                    let skyrim = ((distance - near_distance) / (far_distance - near_distance)).powf(power).min(max);
                    let copied = fo4_fog_opacity(distance, near_distance, [far_distance, power, max]);
                    let opacity = fo4_fog_opacity(distance, fitted[at * 2], [fitted[at * 2 + 1], fitted[4 + at], fitted[6 + at]]);
                    for tone in [0.05f32, 0.15] {
                        let target = source.legacy_graded(mix([tone; 3], mix(encoded(near), encoded(far), skyrim), skyrim), SKYRIM_CONTRAST_PIVOT);
                        let scene = fo4.fo4_linear(source.legacy_graded([tone; 3], SKYRIM_CONTRAST_PIVOT));
                        let off = |fog: [f32; 3], opacity: f32| (dot(fo4.fo4_displayed(mix(scene, fog, opacity)), LEGACY_LUMA) - dot(target, LEGACY_LUMA)).abs() / 8.0;
                        fitted_off += off(mix(linear(0), linear(1), opacity), opacity);
                        source_off += off(mix(source_linear[0], source_linear[1], copied), copied);
                    }
                }
                assert!(fitted_off < 0.045 && fitted_off < source_off.max(0.015), "slot {slot}: mean display error {fitted_off}, copied {source_off}");
            }
            fitted
        };
        let fitted = run(clear, clear_night, grade(1.6, 2.4, 1.5, 1.135, 1.4, 0.42, [0.8941, 0.8392, 0.7725]), grade(1.0, 3.0, 1.4, 1.25, 1.5, 0.8, [0.5137, 0.5294, 0.5176]));
        let opacity = |fitted: &[f32], night: usize, distance: f32| fo4_fog_opacity(distance, fitted[night * 2], [fitted[night * 2 + 1], fitted[4 + night], fitted[6 + night]]);
        assert!(opacity(&fitted, 0, 2000.0) < 0.1, "a clear day's shadows stay dark near the camera: {fitted:?}");
        assert!(opacity(&fitted, 0, 60000.0) < 0.9 && opacity(&fitted, 1, 30000.0) < 0.97, "a clear day's and night's mountains stay in sight: {fitted:?}");
        let fitted = run(storm, storm_night, grade(1.6, 2.4, 2.1, 1.225, 1.65, 0.8, [0.8196, 0.8588, 0.8824]), grade(1.0, 3.0, 2.0, 1.45, 1.6, 0.815, [0.7137, 0.7843, 0.851]));
        assert!(opacity(&fitted, 0, 10000.0) > 0.65 && opacity(&fitted, 0, 20000.0) > 0.85, "a snow storm stays dense: {fitted:?}");
    }

    #[test]
    fn day_fog_power_is_matched_to_fo4s_linear_blend() {
        let weather = |day_fog: [u8; 3]| {
            let mut nam0 = vec![0u8; NAM0_LEN];
            nam0[FOG_NEAR_ROW * NAM0_ROW + DAY_SLOT * 4..][..3].copy_from_slice(&day_fog);
            let mut fnam = float_bytes(&[1000.0, 250000.0, 1000.0, 200000.0, 0.4, 0.4]);
            fnam.resize(FNAM_LEN, 0);
            let mut subs = vec![(*b"NAM0", nam0), (*b"FNAM", fnam)];
            match_legacy_day_fog(&mut subs);
            floats(&subs[1].1)
        };
        let clear = weather([196, 255, 249]);
        assert_eq!(clear[..4], [1000.0, 250000.0, 1000.0, 200000.0]);
        assert_eq!(clear[5], 0.4, "night keeps its power");
        let scale = clear[4] / 0.4;
        assert!((scale - 1.52).abs() < 0.01, "{scale}");
        let fog = dot([196.0 / 255.0, 1.0, 249.0 / 255.0], LEGACY_LUMA);
        let legacy = FOG_MATCH_SCENE + FOG_MATCH_OPACITY * (fog - FOG_MATCH_SCENE);
        let opacity = FOG_MATCH_OPACITY.powf(scale);
        let fo4 = (FOG_MATCH_SCENE.powf(SKY_GAMMA) * (1.0 - opacity) + fog.powf(SKY_GAMMA) * opacity).powf(1.0 / SKY_GAMMA);
        assert!((fo4 - legacy).abs() < 1e-4, "{fo4} {legacy}");
        assert_eq!(weather([71, 54, 35])[4], 0.4);
    }

    #[test]
    fn far_fog_that_outshines_the_horizon_takes_its_colour_past_the_legacy_draw_distance() {
        let far_fog = |day_far: f32, fog: [u8; 3], baked_horizon: [u8; 3]| {
            let mut nam0 = vec![0u8; NAM0_LEN];
            for row in [1, 12, 17, 18] {
                nam0[row * NAM0_ROW + DAY_SLOT * 4..][..3].copy_from_slice(&fog);
            }
            nam0[HORIZON_ROW * NAM0_ROW + DAY_SLOT * 4..][..3].copy_from_slice(&baked_horizon);
            let mut fnam = float_bytes(&[1000.0, day_far]);
            fnam.resize(FNAM_LEN, 0);
            let mut subs = vec![(*b"NAM0", nam0), (*b"FNAM", fnam)];
            let day = SkyGrade { sky_scale: 2.4, ..goodsprings_day() };
            fade_far_fog_into_horizon(&mut subs, &[None, Some(day), None, None]);
            [12, 17, 18].map(|row| <[u8; 3]>::try_from(&subs[0].1[row * NAM0_ROW + DAY_SLOT * 4..][..3]).unwrap())
        };
        assert_eq!(far_fog(250000.0, [196, 255, 249], [133, 152, 110]), [[198, 226, 164], [196, 255, 249], [198, 226, 164]]);
        assert_eq!(far_fog(200000.0, [150, 168, 190], [190, 190, 160]), [[150, 168, 190]; 3]);
        assert_eq!(far_fog(30000.0, [196, 255, 249], [133, 152, 110]), [[196, 255, 249]; 3]);
    }

    #[test]
    fn brightness_comes_from_the_legacy_brightness_slot_not_the_contrast_pivot() {
        let rec = |subs: Vec<(Sig, Vec<u8>)>| Rec {
            sig: *b"IMGS",
            form_id: 1,
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let base = rec(vec![
            (*b"EDID", b"Base\0".to_vec()),
            (*b"HNAM", float_bytes(&[5.0, 0.02, 0.33, 0.1, 10.0, 0.5, 1.1, 1.0, 0.18])),
            (*b"CNAM", float_bytes(&[1.1, 1.0, 1.1])),
            (*b"TNAM", float_bytes(&[0.33, 0.98, 0.57, 0.0])),
        ]);
        let imad = rec(vec![
            (*b"EDID", b"Day\0".to_vec()),
            ([0x12, b'I', b'A', b'D'], float_bytes(&[0.0, 0.0, 1.0, 1.0])),
            ([0x52, b'I', b'A', b'D'], float_bytes(&[0.0, 0.0, 1.0, 0.0])),
            ([0x14, b'I', b'A', b'D'], float_bytes(&[0.0, 0.0, 1.0, 1.0])),
            ([0x54, b'I', b'A', b'D'], float_bytes(&[0.0, 1.1, 1.0, 0.0])),
        ]);
        let subs = weather_image_subs(&base, Some(&imad), 1, false).unwrap();
        let cinematic = floats(&subs.iter().find(|s| s.sig == *b"CNAM").unwrap().data);
        assert_eq!(cinematic[1], 1.1);
    }

    #[test]
    fn climate_rows_by_game() {
        let row = |id: u32, size: usize| [id.to_le_bytes().to_vec(), vec![1; size - 4]].concat();
        let fnv = [row(0x802, 12), row(0, 12), row(0x803, 12)].concat();
        assert_eq!(climate_weathers(&fnv, false).collect::<Vec<_>>(), [0x802, 0x803]);
        let fo3 = [row(0x804, 8), row(0x805, 8)].concat();
        assert_eq!(climate_weathers(&fo3, true).collect::<Vec<_>>(), [0x804, 0x805]);
    }
}
