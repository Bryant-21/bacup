//! Starfield `.mat` resolution for SFScene.
//!
//! A `.mat` (the JSON form of a material-database object graph) stores only what it overrides. A material is
//! resolved by loading its root object's parent (a shader model such as `3LayerStandard.mat`, or another
//! material) first, then overlaying the file's `Summary` layers. A layer whose own `Parent` names a different
//! material starts from that material's first layer (`MetalRust01.mat` and the like), so a layer listed with
//! `"Textures": null` still gets its texture set. The root object's components (alpha, decal, effect, emissive,
//! translucency) are read after the parent's, field by field. The blender objects supply the PositionContrast
//! parameters that the `Summary` lacks.
//!
//! Field meanings and confidence: blender float params 2 / 3 / 4 are position / contrast / mask intensity (4
//! equals `Summary` MaskIntensity in every extracted material, so high; 2 and 3 medium). Texture-set float
//! param 0 is normal intensity and root `ParamBool` 0 is two-sided (both medium). Layer and blender defaults
//! follow the shader models: white albedo, flat normal, roughness 0.5, AO / opacity / mask 1, tint strength 0,
//! position 0.5, contrast 1 (medium, since the abstract `Layered/Root` objects are not in the extract).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// Layers SFScene composites; extra layers of a material are dropped with a warning.
pub const MAX_LAYERS: usize = 4;
const MAX_DEPTH: usize = 16;

/// Texture slots of a layer, in `LayerDef::textures` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexKind {
    Albedo,
    Normal,
    Roughness,
    Metalness,
    Ao,
    Opacity,
    Emissive,
    Transmissive,
}

pub const TEX_KINDS: [(TexKind, &str); 8] = [
    (TexKind::Albedo, "Albedo"),
    (TexKind::Normal, "Normal"),
    (TexKind::Roughness, "Roughness"),
    (TexKind::Metalness, "Metalness"),
    (TexKind::Ao, "AmbientOcclusion"),
    (TexKind::Opacity, "Opacity"),
    (TexKind::Emissive, "Emissive"),
    (TexKind::Transmissive, "Transmissive"),
];

/// A texture file, or the constant the shader reads where there is none.
#[derive(Debug, Clone, PartialEq)]
pub struct TexSlot {
    pub path: String,
    pub value: [f32; 4],
}

impl TexSlot {
    fn constant(value: [f32; 4]) -> Self {
        Self { path: String::new(), value }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UvStream {
    pub channel: u32,
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

impl Default for UvStream {
    fn default() -> Self {
        Self { channel: 0, scale: [1.0, 1.0], offset: [0.0, 0.0] }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerDef {
    pub textures: [TexSlot; 8],
    /// rgb and strength: the colour is multiplied by `lerp(1, rgb, a)`.
    pub tint: [f32; 4],
    pub vertex_tint: bool,
    pub uv: UvStream,
    pub normal_intensity: f32,
}

impl Default for LayerDef {
    fn default() -> Self {
        let slot = |kind| {
            TexSlot::constant(match kind {
                TexKind::Albedo | TexKind::Ao | TexKind::Opacity => [1.0; 4],
                TexKind::Normal => [0.5, 0.5, 1.0, 1.0],
                TexKind::Roughness => [0.5, 0.5, 0.5, 1.0],
                TexKind::Metalness | TexKind::Emissive | TexKind::Transmissive => [0.0, 0.0, 0.0, 1.0],
            })
        };
        Self {
            textures: TEX_KINDS.map(|(kind, _)| slot(kind)),
            tint: [1.0, 1.0, 1.0, 0.0],
            vertex_tint: false,
            uv: UvStream::default(),
            normal_intensity: 1.0,
        }
    }
}

impl LayerDef {
    pub fn texture(&self, kind: TexKind) -> &TexSlot {
        &self.textures[kind as usize]
    }
}

/// Blend modes as the shader numbers them (`starfield_layered.glsl`).
pub const BLEND_LINEAR: i64 = 0;
pub const BLEND_ADDITIVE: i64 = 1;
pub const BLEND_POSITION_CONTRAST: i64 = 2;
pub const BLEND_NONE: i64 = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct BlendGates {
    pub albedo: bool,
    pub normal: bool,
    pub roughness: bool,
    pub metalness: bool,
    pub ao: bool,
    pub opacity: bool,
}

/// The blender that composites one layer (layer `i` uses `MatDef::blenders[i - 1]`).
#[derive(Debug, Clone, PartialEq)]
pub struct BlenderDef {
    pub mask: TexSlot,
    pub mask_uv: UvStream,
    pub mode: i64,
    pub mask_intensity: f32,
    pub position: f32,
    pub contrast: f32,
    pub gates: BlendGates,
    pub additive_normal: bool,
    /// Vertex-colour channel multiplied into the mask, only when the blender's VertexAlpha is set.
    pub vertex_channel: Option<usize>,
}

impl Default for BlenderDef {
    fn default() -> Self {
        Self {
            mask: TexSlot::constant([1.0; 4]),
            mask_uv: UvStream::default(),
            mode: BLEND_LINEAR,
            mask_intensity: 1.0,
            position: 0.5,
            contrast: 1.0,
            gates: BlendGates { albedo: true, normal: true, roughness: true, metalness: true, ao: true, opacity: true },
            additive_normal: false,
            vertex_channel: None,
        }
    }
}

/// How a layered emitter's second and third layers combine with the emission so far (`*BlenderMode`).
pub const EMIT_LERP: i64 = 0;
pub const EMIT_ADDITIVE: i64 = 1;
pub const EMIT_MULTIPLY: i64 = 2;
pub const EMIT_SUBTRACT: i64 = 3;

/// The second or third layer of a `LayeredEmissivityComponent`: the emissive map of `layer`, combined by `mode`
/// with the weight of blender `blender` (`BLEND_LAYER_n`).
#[derive(Debug, Clone, PartialEq)]
pub struct ExtraEmitter {
    pub active: bool,
    pub layer: usize,
    pub tint: [f32; 4],
    pub mask_layer: Option<usize>,
    pub blender: usize,
    pub mode: i64,
}

impl ExtraEmitter {
    fn new(layer: usize, blender: usize) -> Self {
        Self { active: false, layer, tint: [1.0; 4], mask_layer: None, blender, mode: EMIT_LERP }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmitterDef {
    pub enabled: bool,
    pub layer: usize,
    pub tint: [f32; 4],
    /// Layer index whose blender weight masks the emission (`Blender1` is layer 1).
    pub mask_layer: Option<usize>,
    pub luminous_emittance: f32,
    pub exposure_offset: f32,
    pub adaptive: bool,
    /// Emissive map values below this (max of rgb) do not emit. Low confidence: read from the field name.
    pub clip_threshold: f32,
    /// Second and third layers; only a layered emitter has them active.
    pub extra: [ExtraEmitter; 2],
}

impl Default for EmitterDef {
    fn default() -> Self {
        Self {
            enabled: false,
            layer: 0,
            tint: [1.0; 4],
            mask_layer: None,
            luminous_emittance: 100.0,
            exposure_offset: 0.0,
            adaptive: false,
            clip_threshold: 0.0,
            extra: [ExtraEmitter::new(1, 0), ExtraEmitter::new(2, 1)],
        }
    }
}

/// Emittance (nits) that reads as display white under the studio exposure. Low confidence: the game exposes
/// against its own eye adaptation, which the studio view lacks.
pub const EMITTANCE_REFERENCE_NITS: f32 = 100.0;
/// Brightest emission scale, in multiples of display white. It is high on purpose: the scale multiplies the
/// filtered emissive map, so sparse bright texels (the Starborn star field at 30000 nits) keep their energy in
/// the mips, and the display clamp limits a single pixel.
pub const MAX_EMISSIVE_SCALE: f32 = 1024.0;

impl EmitterDef {
    /// Multiplier from the emissive map to light units.
    pub fn scale(&self) -> f32 {
        if !self.enabled {
            return 0.0;
        }
        let scale = if self.adaptive {
            self.exposure_offset.clamp(-8.0, 8.0).exp2()
        } else {
            self.luminous_emittance / EMITTANCE_REFERENCE_NITS
        };
        (scale * self.tint[3]).clamp(0.0, MAX_EMISSIVE_SCALE)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranslucencyDef {
    pub enabled: bool,
    pub thin: bool,
    pub scale: f32,
    pub width: f32,
    pub layer: usize,
}

impl Default for TranslucencyDef {
    fn default() -> Self {
        Self { enabled: false, thin: true, scale: 1.0, width: 0.5, layer: 0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UvTarget {
    Layer(usize),
    /// The blender that composites layer `i + 1` (`blenders[i]`).
    Blender(usize),
}

/// One `BSFloatCurve`: control points over `[min_input, max_input]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Curve {
    pub controls: Vec<(f32, f32)>,
    pub min_input: f32,
    pub max_input: f32,
    pub mirror: bool,
}

impl Curve {
    /// shortcut: every curve type is sampled linearly between controls (99.9% of the extract is `Linear`; two
    /// curves are `QuadraticBezier`, the Starborn blink mask among them). Upgrade when a bezier shape shows.
    fn sample(&self, time: f32) -> f32 {
        let span = self.max_input - self.min_input;
        let mut x = if span > 0.0 { (time / span).rem_euclid(if self.mirror { 2.0 } else { 1.0 }) } else { 0.0 };
        if x > 1.0 {
            x = 2.0 - x;
        }
        let x = self.min_input + x * span;
        let Some(&first) = self.controls.first() else { return 0.0 };
        let mut prev = first;
        for &c in &self.controls {
            if x <= c.0 {
                let t = if c.0 > prev.0 { (x - prev.0) / (c.0 - prev.0) } else { 1.0 };
                return prev.1 + (c.1 - prev.1) * t.clamp(0.0, 1.0);
            }
            prev = c;
        }
        prev.1
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum UvController {
    Curves([Curve; 2]),
    /// `Float2DLerpController` (every easing sampled linearly).
    Lerp { start: [f32; 2], end: [f32; 2], duration: f32 },
}

/// A `BSBind` controller that scrolls a UV offset (`UVOffset`, `BlenderUVOffset`, a UV stream's `Offset`).
#[derive(Debug, Clone, PartialEq)]
pub struct UvAnim {
    pub target: UvTarget,
    pub controller: UvController,
    /// Which offset components the controller drives (`Mask` "X;Y").
    pub mask: [bool; 2],
}

impl UvAnim {
    /// The offset at `time` seconds (looping), keeping the components the controller does not drive.
    pub fn offset(&self, time: f32, rest: [f32; 2]) -> [f32; 2] {
        let value = match &self.controller {
            UvController::Curves(c) => [c[0].sample(time), c[1].sample(time)],
            UvController::Lerp { start, end, duration } => {
                let t = if *duration > 0.0 { (time / duration).fract() } else { 0.0 };
                [start[0] + (end[0] - start[0]) * t, start[1] + (end[1] - start[1]) * t]
            }
        };
        [if self.mask[0] { value[0] } else { rest[0] }, if self.mask[1] { value[1] } else { rest[1] }]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    Opaque,
    Test,
    Blend,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatDef {
    pub filename: String,
    pub layers: Vec<LayerDef>,
    /// `blenders[i]` composites `layers[i + 1]`; a one-layer material may still keep blenders as emission masks.
    pub blenders: Vec<BlenderDef>,
    pub has_opacity: bool,
    pub alpha_test_threshold: f32,
    pub opacity_layer: usize,
    pub overall_alpha: f32,
    pub is_decal: bool,
    pub is_effect: bool,
    pub is_glass: bool,
    pub two_sided: bool,
    pub emissive: EmitterDef,
    pub translucency: TranslucencyDef,
    pub uv_anims: Vec<UvAnim>,
    /// Decal `RenderLayer`: 0 bottom, 1 middle, 2 top.
    pub render_layer: i64,
}

impl Default for MatDef {
    fn default() -> Self {
        Self {
            filename: String::new(),
            layers: Vec::new(),
            blenders: Vec::new(),
            has_opacity: false,
            alpha_test_threshold: 0.5,
            opacity_layer: 0,
            overall_alpha: 1.0,
            is_decal: false,
            is_effect: false,
            is_glass: false,
            two_sided: false,
            emissive: EmitterDef::default(),
            translucency: TranslucencyDef::default(),
            uv_anims: Vec::new(),
            render_layer: 0,
        }
    }
}

impl MatDef {
    /// One-layer default for when no `.mat` is found.
    pub fn fallback(filename: String) -> Self {
        Self { filename, layers: vec![LayerDef::default()], ..Self::default() }
    }

    /// Alpha test when the material has opacity and a positive threshold, blending for other opacity,
    /// effects and decals.
    pub fn alpha_mode(&self) -> AlphaMode {
        if self.is_effect || self.is_decal || (self.has_opacity && self.alpha_test_threshold <= 0.0) {
            AlphaMode::Blend
        } else if self.has_opacity {
            AlphaMode::Test
        } else {
            AlphaMode::Opaque
        }
    }

    pub fn casts_shadow(&self) -> bool {
        self.alpha_mode() == AlphaMode::Opaque
    }
}

// JSON helpers: the extracted files mix numbers and numeric strings.

fn num(v: Option<&Value>) -> Option<f32> {
    match v? {
        Value::Number(n) => n.as_f64().map(|f| f as f32),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(f32::from(u8::from(*b))),
        _ => None,
    }
}

fn boolean(v: Option<&Value>) -> Option<bool> {
    match v? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => Some(s.eq_ignore_ascii_case("true")),
        Value::Number(n) => n.as_f64().map(|f| f != 0.0),
        _ => None,
    }
}

fn text(v: Option<&Value>) -> Option<&str> {
    v?.as_str()
}

/// Strips `{"Data": …, "Type": …}` wrappers and `Value` members down to the payload.
fn payload(mut v: &Value) -> &Value {
    loop {
        match v {
            Value::Object(o) if o.contains_key("Data") => v = &o["Data"],
            Value::Object(o) if o.len() <= 2 && o.contains_key("Value") => v = &o["Value"],
            _ => return v,
        }
    }
}

/// Strips `{"Data": …}` wrappers only (a `{Key, Value}` pair must keep its key).
fn data_of(mut v: &Value) -> &Value {
    while let Value::Object(o) = v
        && let Some(inner) = o.get("Data")
    {
        v = inner;
    }
    v
}

fn color4(v: Option<&Value>) -> Option<[f32; 4]> {
    let o = payload(v?).as_object()?;
    let c = |k: &str, d: f32| num(o.get(k)).unwrap_or(d);
    Some([c("x", 1.0), c("y", 1.0), c("z", 1.0), c("w", 1.0)])
}

/// `MATERIAL_LAYER_n` / `BlenderN`-style selectors.
fn selector(v: Option<&Value>, prefix: &str) -> Option<usize> {
    text(v)?.strip_prefix(prefix)?.parse().ok()
}

fn normalize_mat_path(path: &str) -> String {
    let p = path.replace('\\', "/").to_lowercase();
    let p = p.trim_start_matches('/');
    p.strip_prefix("data/").unwrap_or(p).to_string()
}

fn normalize_tex_path(path: &str) -> String {
    path.replace('\\', "/")
}

fn read_uv(v: Option<&Value>, uv: &mut UvStream) {
    let Some(Value::Object(o)) = v else { return };
    if let Some(c) = num(o.get("Channel")) {
        uv.channel = u32::from(c >= 1.0);
    }
    if let Some(Value::Object(s)) = o.get("Scale") {
        uv.scale = [num(s.get("x")).unwrap_or(uv.scale[0]), num(s.get("y")).unwrap_or(uv.scale[1])];
    }
    if let Some(Value::Object(s)) = o.get("Offset") {
        uv.offset = [num(s.get("x")).unwrap_or(uv.offset[0]), num(s.get("y")).unwrap_or(uv.offset[1])];
    }
}

/// A texture entry: `UseReplacement` switches to the constant, an empty `File` clears the inherited file.
fn read_texture(v: Option<&Value>, slot: &mut TexSlot) {
    let Some(Value::Object(o)) = v else { return };
    let replacement = boolean(o.get("UseReplacement")).unwrap_or(false);
    match o.get("File") {
        _ if replacement => slot.path.clear(),
        Some(Value::String(f)) => slot.path = normalize_tex_path(f),
        _ => {}
    }
    if replacement && let Some(c) = color4(o.get("Replacement")) {
        slot.value = c;
    }
}

fn read_layer(v: &Map<String, Value>, layer: &mut LayerDef) {
    if let Some(Value::Object(textures)) = v.get("Textures") {
        for (kind, name) in TEX_KINDS {
            read_texture(textures.get(name), &mut layer.textures[kind as usize]);
        }
    }
    if let Some(tint) = color4(v.get("Tint")) {
        layer.tint = tint;
    }
    if let Some(b) = boolean(v.get("UseVertexColorAsTint")) {
        layer.vertex_tint = b;
    }
    read_uv(v.get("UVStream"), &mut layer.uv);
}

fn blend_mode(name: &str) -> Option<i64> {
    Some(match name.to_lowercase().replace([' ', '_'], "").as_str() {
        "linear" | "lerp" | "charactercombine" | "skin" => BLEND_LINEAR,
        "additive" | "add" => BLEND_ADDITIVE,
        "positioncontrast" => BLEND_POSITION_CONTRAST,
        "none" => BLEND_NONE,
        _ => return None,
    })
}

fn read_blender(v: &Map<String, Value>, b: &mut BlenderDef) {
    read_texture(v.get("BlendMask"), &mut b.mask);
    read_uv(v.get("UVStream"), &mut b.mask_uv);
    if let Some(mode) = text(v.get("BlendMode")).and_then(blend_mode) {
        b.mode = mode;
    }
    let float = |key: &str, out: &mut f32| {
        if let Some(x) = num(v.get(key)) {
            *out = x;
        }
    };
    float("MaskIntensity", &mut b.mask_intensity);
    float("BlendPosition", &mut b.position);
    float("BlendContrast", &mut b.contrast);
    let flag = |key: &str, out: &mut bool| {
        if let Some(x) = boolean(v.get(key)) {
            *out = x;
        }
    };
    let g = &mut b.gates;
    flag("BlendTextureAlbedo", &mut g.albedo);
    flag("BlendTextureNormal", &mut g.normal);
    flag("BlendTextureRoughness", &mut g.roughness);
    flag("BlendTextureMetal", &mut g.metalness);
    flag("BlendTextureAo", &mut g.ao);
    flag("BlendTextureOpacity", &mut g.opacity);
    flag("BlendTextureAdditiveNormal", &mut b.additive_normal);
    let channel = text(v.get("VertexColorChannel")).and_then(|c| match c.to_lowercase().as_str() {
        "red" | "r" => Some(0),
        "green" | "g" => Some(1),
        "blue" | "b" => Some(2),
        "alpha" | "a" => Some(3),
        _ => None,
    });
    match boolean(v.get("VertexAlpha")) {
        Some(false) => b.vertex_channel = None,
        Some(true) => b.vertex_channel = channel.or(b.vertex_channel).or(Some(3)),
        None => {}
    }
}

fn read_emitter(data: &Map<String, Value>, e: &mut EmitterDef, layered: bool) {
    let get = |k: &str| data.get(k);
    if let Some(b) = boolean(get("Enabled")) {
        e.enabled = b;
    }
    let settings = if layered { data } else { get("Settings").map(payload).and_then(Value::as_object).unwrap_or(data) };
    let s = |k: &str| settings.get(k);
    if let Some(x) = boolean(s("AdaptiveEmittance")) {
        e.adaptive = x;
    }
    if let Some(x) = num(s("ExponentialLuminousEmittance")) {
        e.luminous_emittance = x.clamp(-64.0, 64.0).exp2();
    }
    if let Some(x) = num(s("LuminousEmittance")) {
        e.luminous_emittance = x;
    }
    if let Some(x) = num(s("ExposureOffset")) {
        e.exposure_offset = x;
    }
    if let Some(x) = num(s("EmissiveClipThreshold")) {
        e.clip_threshold = x;
    }
    let (tint, layer, mask) = if layered {
        ("FirstLayerTint", "FirstLayerIndex", "FirstLayerMaskIndex")
    } else {
        ("EmissiveTint", "EmissiveSourceLayer", "EmissiveMaskSourceBlender")
    };
    if let Some(c) = color4(s(tint)) {
        e.tint = c;
    }
    if let Some(l) = selector(s(layer), "MATERIAL_LAYER_") {
        e.layer = l;
    }
    read_mask(s(mask), &mut e.mask_layer);
    if !layered {
        return;
    }
    for (x, (prefix, blender)) in e.extra.iter_mut().zip([("Second", "First"), ("Third", "Second")]) {
        if let Some(b) = boolean(s(&format!("{prefix}LayerActive"))) {
            x.active = b;
        }
        if let Some(l) = selector(s(&format!("{prefix}LayerIndex")), "MATERIAL_LAYER_") {
            x.layer = l;
        }
        if let Some(c) = color4(s(&format!("{prefix}LayerTint"))) {
            x.tint = c;
        }
        read_mask(s(&format!("{prefix}LayerMaskIndex")), &mut x.mask_layer);
        if let Some(b) = selector(s(&format!("{blender}BlenderIndex")), "BLEND_LAYER_") {
            x.blender = b;
        }
        if let Some(mode) = text(s(&format!("{blender}BlenderMode"))) {
            x.mode = match mode {
                "Additive" => EMIT_ADDITIVE,
                "Multiplicative" => EMIT_MULTIPLY,
                "Subtractive" => EMIT_SUBTRACT,
                _ => EMIT_LERP,
            };
        }
    }
}

fn read_mask(v: Option<&Value>, mask_layer: &mut Option<usize>) {
    match text(v) {
        Some("None") => *mask_layer = None,
        Some(m) => *mask_layer = m.strip_prefix("Blender").and_then(|n| n.parse().ok()).or(*mask_layer),
        None => {}
    }
}

/// Settings a material keeps while it is resolved: the single-layer emitter and the layered one are tracked
/// apart because a shader model can carry both with only one enabled.
#[derive(Debug, Clone, Default)]
struct Resolved {
    mat: MatDef,
    single_emitter: EmitterDef,
    layered_emitter: EmitterDef,
    /// `BSBind` directory: binding name to what it drives.
    bindings: HashMap<String, Binding>,
    /// `BSBind` controllers: binding name, controller, driven components.
    controllers: Vec<(String, UvController, [bool; 2])>,
}

#[derive(Debug, Clone, PartialEq)]
enum Binding {
    Target(UvTarget),
    Stream(String),
}

/// Directory entries that address a UV offset (`MaterialPropertyNode` UVOffset / BlenderUVOffset, or a
/// `MaterialUVStreamPropertyNode` Offset).
fn read_bind_directory(data: &Map<String, Value>, bindings: &mut HashMap<String, Binding>) {
    let dir = data.get("upDir").map(data_of).and_then(Value::as_object);
    let Some(Value::Array(children)) = dir.and_then(|d| d.get("Children")).map(data_of) else { return };
    for child in children.iter().map(data_of).filter_map(Value::as_object) {
        let (Some(key), Some(node)) = (text(child.get("Key")), child.get("Value").map(data_of).and_then(Value::as_object)) else {
            continue;
        };
        let index = num(node.get("LayerIndex")).unwrap_or(0.0) as usize;
        let binding = match (text(node.get("Binding")), text(node.get("BindingType"))) {
            (Some("UVOffset"), _) => Binding::Target(UvTarget::Layer(index)),
            (Some("BlenderUVOffset"), _) => Binding::Target(UvTarget::Blender(index)),
            (None, Some("Offset")) => {
                let Some(id) = node.get("StreamID").map(data_of).and_then(|s| text(s.get("ID"))) else { continue };
                Binding::Stream(id.to_string())
            }
            _ => continue,
        };
        bindings.insert(key.to_string(), binding);
    }
}

fn read_curve(v: Option<&Value>) -> Option<Curve> {
    let c = data_of(v?).as_object()?;
    let Value::Array(controls) = data_of(c.get("Controls")?) else { return None };
    let controls = controls
        .iter()
        .map(data_of)
        .filter_map(Value::as_object)
        .filter_map(|p| Some((num(p.get("Input"))?, num(p.get("Value"))?)))
        .collect();
    Some(Curve {
        controls,
        min_input: num(c.get("MinInput")).unwrap_or(0.0),
        max_input: num(c.get("MaxInput")).unwrap_or(1.0),
        mirror: text(c.get("Edge")) == Some("Mirror"),
    })
}

fn read_vec2(v: Option<&Value>) -> Option<[f32; 2]> {
    let o = data_of(v?).as_object()?;
    Some([num(o.get("x"))?, num(o.get("y"))?])
}

/// `Float2DCurveController` / `Float2DLerpController` mappings; other controller kinds are ignored.
fn read_bind_controllers(data: &Map<String, Value>) -> Vec<(String, UvController, [bool; 2])> {
    let controllers = data.get("upControllers").map(data_of).and_then(Value::as_object);
    let Some(Value::Array(mappings)) = controllers.and_then(|c| c.get("MappingsA")).map(data_of) else { return Vec::new() };
    let mut out = Vec::new();
    for m in mappings.iter().map(data_of).filter_map(Value::as_object) {
        let path = m.get("Address").map(data_of).and_then(|a| a.get("Path")).map(data_of);
        let Some(name) = path.and_then(Value::as_array).and_then(|p| text(p.first())) else { continue };
        let Some(c) = m.get("Controller").map(data_of).and_then(Value::as_object) else { continue };
        let controller = if let Some(curve) = c.get("Curve").map(data_of).and_then(Value::as_object) {
            let (Some(x), Some(y)) = (read_curve(curve.get("XCurve")), read_curve(curve.get("YCurve"))) else { continue };
            UvController::Curves([x, y])
        } else if let (Some(start), Some(end)) = (read_vec2(c.get("Start")), read_vec2(c.get("End"))) {
            UvController::Lerp { start, end, duration: num(c.get("Duration")).unwrap_or(1.0) }
        } else {
            continue;
        };
        if boolean(c.get("Loop")) == Some(false) {
            // A one-shot controller rests at its start in a viewer.
            continue;
        }
        let mask = text(c.get("Mask")).unwrap_or("X;Y");
        out.push((name.to_string(), controller, [mask.contains('X'), mask.contains('Y')]));
    }
    out
}

/// Scroll controllers whose binding reaches a layer or blender UV offset.
fn uv_anims(r: &Resolved, streams: &HashMap<String, Vec<UvTarget>>) -> Vec<UvAnim> {
    let mut out = Vec::new();
    for (name, controller, mask) in &r.controllers {
        let targets = match r.bindings.get(name) {
            Some(Binding::Target(t)) => vec![*t],
            Some(Binding::Stream(id)) => streams.get(id).cloned().unwrap_or_default(),
            None => continue,
        };
        out.extend(targets.into_iter().map(|target| UvAnim { target, controller: controller.clone(), mask: *mask }));
    }
    out
}

fn read_root_components(root: &Map<String, Value>, r: &mut Resolved) {
    let Some(Value::Array(components)) = root.get("Components") else { return };
    for component in components {
        let Some(c) = component.as_object() else { continue };
        let Some(data) = c.get("Data").and_then(Value::as_object) else { continue };
        let m = &mut r.mat;
        match text(c.get("Type")).unwrap_or("") {
            "BSMaterial::AlphaSettingsComponent" => {
                if let Some(x) = boolean(data.get("HasOpacity")) {
                    m.has_opacity = x;
                }
                if let Some(x) = num(data.get("AlphaTestThreshold")) {
                    m.alpha_test_threshold = x;
                }
                if let Some(x) = selector(data.get("OpacitySourceLayer"), "MATERIAL_LAYER_") {
                    m.opacity_layer = x;
                }
            }
            "BSMaterial::DecalSettingsComponent" => {
                if let Some(x) = boolean(data.get("IsDecal")) {
                    m.is_decal = x;
                }
                if let Some(x) = num(data.get("MaterialOverallAlpha")) {
                    m.overall_alpha = x;
                }
                let projected = data.get("ProjectedDecalSetting").map(payload).and_then(Value::as_object);
                match text(projected.and_then(|p| p.get("RenderLayer"))) {
                    Some("Bottom") => m.render_layer = 0,
                    Some("Middle") => m.render_layer = 1,
                    Some("Top") => m.render_layer = 2,
                    _ => {}
                }
            }
            "BSMaterial::EffectSettingsComponent" => {
                m.is_effect = true;
                if let Some(x) = boolean(data.get("IsGlass")) {
                    m.is_glass = x;
                }
                if let Some(x) = num(data.get("MaterialOverallAlpha")) {
                    m.overall_alpha = x;
                }
            }
            "BSMaterial::ShaderRouteComponent" => {
                if text(data.get("Route")) == Some("Effect") {
                    m.is_effect = true;
                }
            }
            "BSMaterial::ParamBool" if num(c.get("Index")) == Some(0.0) => {
                if let Some(x) = boolean(data.get("Value")) {
                    m.two_sided = x;
                }
            }
            "BSBind::DirectoryComponent" => read_bind_directory(data, &mut r.bindings),
            "BSBind::ControllerComponent" => r.controllers = read_bind_controllers(data),
            "BSMaterial::LayeredEmissivityComponent" => read_emitter(data, &mut r.layered_emitter, true),
            "BSMaterial::EmissiveSettingsComponent" => read_emitter(data, &mut r.single_emitter, false),
            "BSMaterial::TranslucencySettingsComponent" => {
                let t = &mut m.translucency;
                if let Some(x) = boolean(data.get("Enabled")) {
                    t.enabled = x;
                }
                if let Some(s) = data.get("Settings").map(payload).and_then(Value::as_object) {
                    if let Some(x) = boolean(s.get("Thin")) {
                        t.thin = x;
                    }
                    if let Some(x) = num(s.get("TransmissiveScale")) {
                        t.scale = x;
                    }
                    if let Some(x) = num(s.get("TransmittanceWidth")) {
                        t.width = x;
                    }
                    if let Some(x) = selector(s.get("TransmittanceSourceLayer"), "MATERIAL_LAYER_") {
                        t.layer = x;
                    }
                }
            }
            _ => {}
        }
    }
}

/// Object-graph lookups the `Summary` lacks: blender PositionContrast parameters and layer normal intensities.
/// Returns which layers and blenders read each UV stream object, for stream-bound scroll controllers.
fn read_object_params(objects: &[Value], root: &Map<String, Value>, mat: &mut MatDef) -> HashMap<String, Vec<UvTarget>> {
    let mut streams: HashMap<String, Vec<UvTarget>> = HashMap::new();
    let by_id: HashMap<&str, &Map<String, Value>> = objects
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|o| Some((text(o.get("ID"))?, o)))
        .collect();
    let components = |o: &Map<String, Value>| -> Vec<Map<String, Value>> {
        o.get("Components").and_then(Value::as_array).map_or_else(Vec::new, |a| {
            a.iter().filter_map(|c| c.as_object().cloned()).collect()
        })
    };
    let link = |o: &Map<String, Value>, ty: &str, index: f32| -> Option<String> {
        components(o).into_iter().find_map(|c| {
            (text(c.get("Type")) == Some(ty) && num(c.get("Index")).unwrap_or(0.0) == index)
                .then(|| c.get("Data").and_then(|d| text(d.get("ID"))).map(str::to_string))
                .flatten()
        })
    };
    let floats = |o: &Map<String, Value>| -> HashMap<i64, f32> {
        components(o)
            .into_iter()
            .filter(|c| text(c.get("Type")) == Some("BSMaterial::MaterialParamFloat"))
            .filter_map(|c| Some((num(c.get("Index"))? as i64, num(c.get("Data").and_then(|d| d.get("Value")))?)))
            .collect()
    };

    let first = |o: &Map<String, Value>, ty: &str| -> Option<Map<String, Value>> {
        components(o).into_iter().find(|c| text(c.get("Type")) == Some(ty)).and_then(|c| c.get("Data")?.as_object().cloned())
    };
    let vec2 = |o: &Map<String, Value>, ty: &str| -> Option<[f32; 2]> {
        let data = first(o, ty)?;
        let v = payload(data.get("Value")?).as_object()?;
        Some([num(v.get("x"))?, num(v.get("y"))?])
    };

    // A blender can exist without a layer to composite: one-layer emissive materials mask their emission with it.
    for i in 0..MAX_LAYERS - 1 {
        let Some(obj) = link(root, "BSMaterial::BlenderID", i as f32).and_then(|id| by_id.get(id.as_str()).copied())
        else {
            continue;
        };
        while mat.blenders.len() <= i {
            mat.blenders.push(BlenderDef::default());
        }
        let blender = &mut mat.blenders[i];
        if blender.mask.path.is_empty()
            && let Some(file) = first(obj, "BSMaterial::MRTextureFile").and_then(|d| text(d.get("FileName")).map(str::to_string))
        {
            blender.mask.path = normalize_tex_path(&file);
        }
        let stream = link(obj, "BSMaterial::UVStreamID", 0.0);
        if let Some(id) = &stream {
            streams.entry(id.clone()).or_default().push(UvTarget::Blender(i));
        }
        if let Some(uv) = stream.and_then(|id| by_id.get(id.as_str()).copied()) {
            if let Some(scale) = vec2(uv, "BSMaterial::Scale") {
                blender.mask_uv.scale = scale;
            }
            if let Some(offset) = vec2(uv, "BSMaterial::Offset") {
                blender.mask_uv.offset = offset;
            }
            if let Some(channel) = first(uv, "BSMaterial::Channel").and_then(|d| text(d.get("Value")).map(str::to_string)) {
                blender.mask_uv.channel = u32::from(channel == "Two");
            }
        }
        let params = floats(obj);
        if let Some(&x) = params.get(&2) {
            blender.position = x;
        }
        if let Some(&x) = params.get(&3) {
            blender.contrast = x;
        }
        if let Some(&x) = params.get(&4) {
            blender.mask_intensity = x;
        }
    }
    for (i, layer) in mat.layers.iter_mut().enumerate() {
        let layer_obj = link(root, "BSMaterial::LayerID", i as f32).and_then(|id| by_id.get(id.as_str()).copied());
        let stream = layer_obj.and_then(|l| link(l, "BSMaterial::UVStreamID", 0.0));
        if let Some(id) = &stream {
            streams.entry(id.clone()).or_default().push(UvTarget::Layer(i));
        }
        if let Some(uv) = stream.and_then(|id| by_id.get(id.as_str()).copied()) {
            if let Some(scale) = vec2(uv, "BSMaterial::Scale") {
                layer.uv.scale = scale;
            }
            if let Some(offset) = vec2(uv, "BSMaterial::Offset") {
                layer.uv.offset = offset;
            }
            if let Some(channel) = first(uv, "BSMaterial::Channel").and_then(|d| text(d.get("Value")).map(str::to_string)) {
                layer.uv.channel = u32::from(channel == "Two");
            }
        }
        let texture_set = layer_obj
            .and_then(|l| link(l, "BSMaterial::MaterialID", 0.0))
            .and_then(|id| by_id.get(id.as_str()).copied())
            .and_then(|m| link(m, "BSMaterial::TextureSetID", 0.0))
            .and_then(|id| by_id.get(id.as_str()).copied());
        if let Some(&x) = texture_set.and_then(|t| floats(t).get(&0).copied()).as_ref() {
            layer.normal_intensity = x;
        }
    }
    streams
}

/// Loads and resolves `.mat` files under an extracted Starfield data directory, caching by path.
#[derive(Debug)]
pub struct MatResolver {
    extracted: PathBuf,
    cache: HashMap<String, Option<Resolved>>,
    stack: Vec<String>,
}

impl MatResolver {
    pub fn new(extracted: &Path) -> Self {
        Self { extracted: extracted.to_path_buf(), cache: HashMap::new(), stack: Vec::new() }
    }

    /// The material at `path` (`Materials\…\X.mat`, case-insensitive, with or without `Data\`).
    pub fn resolve(&mut self, path: &str) -> Option<MatDef> {
        let extracted = self.extracted.clone();
        self.resolve_with(path, &mut |key| source_vfs::read(super::load::resolve_texture(key, &extracted)?).ok())
    }

    /// `resolve` with `read` supplying the bytes of a normalised `.mat` path (`materials/…`), so other asset
    /// sources (archives, the FO4 backend's texture dirs) share this resolver.
    pub fn resolve_with(&mut self, path: &str, read: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Option<MatDef> {
        let mut r = self.resolve_inner(path, read)?;
        let m = &mut r.mat;
        m.emissive = if r.single_emitter.enabled { r.single_emitter } else { r.layered_emitter };
        if m.layers.is_empty() {
            m.layers.push(LayerDef::default());
        }
        if m.layers.len() > MAX_LAYERS {
            log::warn!("{}: {} layers, rendering the first {MAX_LAYERS}", m.filename, m.layers.len());
            m.layers.truncate(MAX_LAYERS);
        }
        let blenders = (m.layers.len() - 1).max(m.blenders.len()).min(MAX_LAYERS - 1);
        m.blenders.resize(blenders, BlenderDef::default());
        Some(r.mat)
    }

    fn file(key: &str, read: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Option<Value> {
        let bytes = read(key)?;
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        serde_json::from_slice(bytes).inspect_err(|e| log::warn!("{key}: {e}")).ok()
    }

    fn resolve_inner(&mut self, path: &str, read: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Option<Resolved> {
        let key = normalize_mat_path(path);
        if let Some(hit) = self.cache.get(&key) {
            return hit.clone();
        }
        if self.stack.len() >= MAX_DEPTH || self.stack.contains(&key) {
            log::warn!("{key}: cyclic or too deep material inheritance");
            return None;
        }
        let Some(json) = Self::file(&key, read) else {
            // The abstract database roots have no loose file; everything below them starts from defaults.
            if key.contains("layered/root/") {
                return Some(Resolved::default());
            }
            log::warn!("material not found: {path}");
            self.cache.insert(key, None);
            return None;
        };
        self.stack.push(key.clone());
        let resolved = self.build(&key, &json, read);
        self.stack.pop();
        self.cache.insert(key, Some(resolved.clone()));
        Some(resolved)
    }

    fn build(&mut self, key: &str, json: &Value, read: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Resolved {
        let empty = Map::new();
        let raw = json.as_object().unwrap_or(&empty);
        let objects: &[Value] = raw.get("Objects").and_then(Value::as_array).map_or(&[], Vec::as_slice);
        let root = objects
            .iter()
            .filter_map(Value::as_object)
            .find(|o| !o.contains_key("ID"))
            .or_else(|| objects.first().and_then(Value::as_object))
            .unwrap_or(&empty);
        let parent = text(root.get("Parent"))
            .filter(|p| !p.is_empty())
            .or_else(|| raw.get("Import").and_then(Value::as_array).and_then(|a| text(a.first())))
            .unwrap_or("")
            .to_string();
        let mut r = if parent.is_empty() { Resolved::default() } else { self.resolve_inner(&parent, read).unwrap_or_default() };
        r.mat.filename = text(raw.get("Filename")).map_or_else(
            || Path::new(key).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            str::to_string,
        );

        if let Some(Value::Object(summary)) = raw.get("Summary") {
            for n in 1..=6 {
                let Some(Value::Object(layer_json)) = summary.get(&format!("Layer{n}")) else { continue };
                let index = n - 1;
                while r.mat.layers.len() <= index {
                    r.mat.layers.push(LayerDef::default());
                }
                while r.mat.blenders.len() < index {
                    r.mat.blenders.push(BlenderDef::default());
                }
                let layer_parent = text(layer_json.get("Parent")).unwrap_or("");
                if !layer_parent.is_empty()
                    && normalize_mat_path(layer_parent) != normalize_mat_path(&parent)
                    && let Some(inherited) = self.resolve_inner(layer_parent, read)
                    && let Some(first) = inherited.mat.layers.first()
                {
                    r.mat.layers[index] = first.clone();
                }
                read_layer(layer_json, &mut r.mat.layers[index]);
                if index > 0
                    && let Some(Value::Object(blender)) = layer_json.get("Blender")
                {
                    read_blender(blender, &mut r.mat.blenders[index - 1]);
                }
            }
        }
        let streams = read_object_params(objects, root, &mut r.mat);
        read_root_components(root, &mut r);
        r.mat.uv_anims = uv_anims(&r, &streams);
        if key.contains("decal") && !key.contains("shadermodels/") {
            r.mat.is_decal = true;
            r.mat.has_opacity = true;
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, rel: &str, json: &str) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, json).unwrap();
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(
            d,
            "materials/layered/shadermodels/2layerstandard.mat",
            r#"{"Objects":[{"Parent":"Data\\Materials\\Layered\\Root\\LayeredMaterials.mat","Components":[
                {"Type":"BSMaterial::AlphaSettingsComponent","Index":0,"Data":{"AlphaTestThreshold":"0"}},
                {"Type":"BSMaterial::LayeredEmissivityComponent","Index":0,"Data":{"Enabled":"false","LuminousEmittance":"55"}}]}],
              "Summary":{"Layer1":{"Parent":"","Textures":{"Albedo":{"File":"","Replacement":{"x":0,"y":0,"z":0,"w":1},"UseReplacement":false}}},
                         "Layer2":{"Parent":"","Blender":{"BlendMode":"PositionContrast","VertexAlpha":false,"VertexColorChannel":"Red","MaskIntensity":1}}}}"#,
        );
        write(
            d,
            "materials/common/metalrust01.mat",
            r#"{"Objects":[{"Parent":"Data\\MATERIALS\\Layered\\ShaderModels\\2LayerStandard.mat"}],
              "Summary":{"Layer1":{"Parent":"","Textures":{"Albedo":{"File":"Data\\Textures\\rust_color.dds","UseReplacement":false},
                "Roughness":{"File":"","Replacement":{"x":0.8,"y":0.8,"z":0.8,"w":1},"UseReplacement":true}},
                "UVStream":{"Channel":1,"Scale":{"x":4,"y":2},"Offset":{"x":0,"y":0}}}}}"#,
        );
        write(
            d,
            "materials/test/painted.mat",
            r#"{"Objects":[
                {"Parent":"Data\\MATERIALS\\Layered\\ShaderModels\\2LayerStandard.mat","Components":[
                    {"Type":"BSMaterial::BlenderID","Index":0,"Data":{"ID":"res:B1"}},
                    {"Type":"BSMaterial::LayerID","Index":0,"Data":{"ID":"res:L0"}},
                    {"Type":"BSMaterial::EmissiveSettingsComponent","Index":0,"Data":{"Enabled":"true","Settings":{"Data":{
                        "EmissiveTint":{"Data":{"Value":{"Data":{"x":"1","y":"0.5","z":"0","w":"1"},"Type":"XMFLOAT4"}},"Type":"BSMaterial::Color"},
                        "LuminousEmittance":"200","EmissiveMaskSourceBlender":"Blender1"},"Type":"BSMaterial::EmittanceSettings"}}}]},
                {"ID":"res:B1","Components":[{"Type":"BSMaterial::MaterialParamFloat","Index":2,"Data":{"Value":"0.4"}},
                                            {"Type":"BSMaterial::MaterialParamFloat","Index":3,"Data":{"Value":"0.7"}}]},
                {"ID":"res:L0","Components":[{"Type":"BSMaterial::MaterialID","Index":0,"Data":{"ID":"res:M0"}}]},
                {"ID":"res:M0","Components":[{"Type":"BSMaterial::TextureSetID","Index":0,"Data":{"ID":"res:T0"}}]},
                {"ID":"res:T0","Components":[{"Type":"BSMaterial::MaterialParamFloat","Index":0,"Data":{"Value":"0.25"}}]}],
              "Summary":{
                "Layer1":{"Parent":"Data\\MATERIALS\\Layered\\ShaderModels\\2LayerStandard.mat","Tint":{"x":1,"y":0,"z":0,"w":0.5},
                          "Textures":{"Albedo":{"File":"Data\\Textures\\paint_color.dds","UseReplacement":false}}},
                "Layer2":{"Parent":"Data\\Materials\\Common\\MetalRust01.mat","Textures":null,
                          "Blender":{"BlendMode":"PositionContrast","VertexAlpha":true,"VertexColorChannel":"Green",
                                     "BlendTextureMetal":false,"MaskIntensity":0.9,
                                     "BlendMask":{"File":"Data\\Textures\\mask.dds","UseReplacement":false}}}}}"#,
        );
        dir
    }

    #[test]
    fn layers_inherit_their_parent_material_and_overlay_the_summary() {
        let dir = fixture();
        let mat = MatResolver::new(dir.path()).resolve("Materials\\Test\\Painted.mat").unwrap();
        assert_eq!(mat.layers.len(), 2);
        assert_eq!(mat.blenders.len(), 1);

        let base = &mat.layers[0];
        assert_eq!(base.texture(TexKind::Albedo).path, "Data/Textures/paint_color.dds");
        assert_eq!(base.tint, [1.0, 0.0, 0.0, 0.5]);
        assert_eq!(base.normal_intensity, 0.25);
        assert_eq!(base.texture(TexKind::Ao).value, [1.0; 4], "defaults where nothing overrides");

        let rust = &mat.layers[1];
        assert_eq!(rust.texture(TexKind::Albedo).path, "Data/Textures/rust_color.dds", "from the layer's parent .mat");
        assert_eq!(rust.texture(TexKind::Roughness).path, "");
        assert_eq!(rust.texture(TexKind::Roughness).value, [0.8, 0.8, 0.8, 1.0], "replacement constant");
        assert_eq!(rust.uv, UvStream { channel: 1, scale: [4.0, 2.0], offset: [0.0, 0.0] });

        let b = &mat.blenders[0];
        assert_eq!(b.mode, BLEND_POSITION_CONTRAST);
        assert_eq!((b.position, b.contrast), (0.4, 0.7), "blender object float params 2 and 3");
        assert_eq!(b.mask_intensity, 0.9);
        assert_eq!(b.vertex_channel, Some(1));
        assert!(!b.gates.metalness && b.gates.albedo);
        assert_eq!(b.mask.path, "Data/Textures/mask.dds");
    }

    #[test]
    fn root_components_set_emission_and_alpha() {
        let dir = fixture();
        let mat = MatResolver::new(dir.path()).resolve("data/materials/test/painted.mat").unwrap();
        assert!(mat.emissive.enabled, "the single-layer emitter wins over the disabled layered one");
        assert_eq!(mat.emissive.tint, [1.0, 0.5, 0.0, 1.0]);
        assert_eq!(mat.emissive.mask_layer, Some(1));
        assert!((mat.emissive.scale() - 2.0).abs() < 1e-6, "200 nits over the 100-nit reference");
        assert_eq!(mat.alpha_mode(), AlphaMode::Opaque);
        assert!(mat.casts_shadow());
    }

    #[test]
    fn a_one_layer_material_keeps_its_emission_mask_blender_from_the_object_graph() {
        let dir = fixture();
        write(
            dir.path(),
            "materials/test/glow.mat",
            r#"{"Objects":[
                {"Parent":"Data\\MATERIALS\\Layered\\ShaderModels\\2LayerStandard.mat","Components":[
                    {"Type":"BSMaterial::BlenderID","Index":0,"Data":{"ID":"res:B"}},
                    {"Type":"BSMaterial::LayerID","Index":0,"Data":{"ID":"res:L"}}]},
                {"ID":"res:B","Components":[{"Type":"BSMaterial::MRTextureFile","Index":0,"Data":{"FileName":"Data\\Textures\\glow_mask.dds"}},
                                           {"Type":"BSMaterial::UVStreamID","Index":0,"Data":{"ID":"res:U"}}]},
                {"ID":"res:L","Components":[{"Type":"BSMaterial::UVStreamID","Index":0,"Data":{"ID":"res:U"}}]},
                {"ID":"res:U","Components":[{"Type":"BSMaterial::Scale","Index":0,"Data":{"Value":{"Data":{"x":"4","y":"2"},"Type":"XMFLOAT2"}}}]}],
              "Summary":{"Layer1":{"Parent":"Data\\MATERIALS\\Layered\\ShaderModels\\2LayerStandard.mat"}}}"#,
        );
        let mat = MatResolver::new(dir.path()).resolve("materials/test/glow.mat").unwrap();
        assert_eq!(mat.blenders[0].mask.path, "Data/Textures/glow_mask.dds");
        assert_eq!(mat.blenders[0].mask_uv.scale, [4.0, 2.0]);
        assert_eq!(mat.layers[0].uv.scale, [4.0, 2.0], "layer UV stream from the object graph");
    }

    #[test]
    fn layered_emitters_and_scroll_controllers_resolve() {
        let dir = fixture();
        write(
            dir.path(),
            "materials/test/scroll.mat",
            r#"{"Objects":[
                {"Parent":"Data\\MATERIALS\\Layered\\ShaderModels\\2LayerStandard.mat","Components":[
                    {"Type":"BSMaterial::BlenderID","Index":0,"Data":{"ID":"res:B"}},
                    {"Type":"BSMaterial::LayerID","Index":0,"Data":{"ID":"res:L"}},
                    {"Type":"BSMaterial::LayeredEmissivityComponent","Index":0,"Data":{"Enabled":"true","EmissiveClipThreshold":"0.25",
                        "LuminousEmittance":"200","SecondLayerActive":"true","SecondLayerIndex":"MATERIAL_LAYER_1",
                        "SecondLayerMaskIndex":"Blender1","FirstBlenderIndex":"BLEND_LAYER_0","FirstBlenderMode":"Additive"}},
                    {"Type":"BSBind::DirectoryComponent","Index":0,"Data":{"upDir":{"Data":{"Data":{"Children":{"Data":[
                        {"Data":{"Key":"Mask","Value":{"Data":{"Data":{"Binding":"BlenderUVOffset","LayerIndex":"0"}}}}},
                        {"Data":{"Key":"Stream","Value":{"Data":{"Data":{"BindingType":"Offset","StreamID":{"Data":{"ID":"res:U"}}}}}}}]}}}}}},
                    {"Type":"BSBind::ControllerComponent","Index":0,"Data":{"upControllers":{"Data":{"Data":{"MappingsA":{"Data":[
                        {"Data":{"Address":{"Data":{"Path":{"Data":["Mask"]}}},"Controller":{"Data":{"Data":{"Loop":"true","Mask":"X;Y",
                            "Curve":{"Data":{"XCurve":{"Data":{"Controls":{"Data":[{"Data":{"Input":"0","Value":"0"}},{"Data":{"Input":"10","Value":"1"}}]},
                                "Edge":"Mirror","MinInput":"0","MaxInput":"10"}},
                              "YCurve":{"Data":{"Controls":{"Data":[{"Data":{"Input":"0","Value":"0.5"}}]},"MinInput":"0","MaxInput":"10"}}}}}}}}},
                        {"Data":{"Address":{"Data":{"Path":{"Data":["Stream"]}}},"Controller":{"Data":{"Data":{"Loop":"true","Mask":"X",
                            "Duration":"4","Start":{"Data":{"x":"0","y":"0"}},"End":{"Data":{"x":"2","y":"9"}}}}}}}]}}}}}}]},
                {"ID":"res:B","Components":[]},
                {"ID":"res:L","Components":[{"Type":"BSMaterial::UVStreamID","Index":0,"Data":{"ID":"res:U"}}]},
                {"ID":"res:U","Components":[]}],
              "Summary":{"Layer1":{"Parent":""}}}"#,
        );
        let mat = MatResolver::new(dir.path()).resolve("materials/test/scroll.mat").unwrap();
        let e = &mat.emissive;
        assert!(e.enabled && e.extra[0].active && !e.extra[1].active);
        assert_eq!((e.extra[0].layer, e.extra[0].mask_layer, e.extra[0].blender, e.extra[0].mode), (1, Some(1), 0, EMIT_ADDITIVE));
        assert_eq!(e.clip_threshold, 0.25);

        assert_eq!(mat.uv_anims.len(), 2);
        let mask = mat.uv_anims.iter().find(|a| a.target == UvTarget::Blender(0)).unwrap();
        assert_eq!(mask.offset(5.0, [7.0, 7.0]), [0.5, 0.5]);
        assert_eq!(mask.offset(15.0, [7.0, 7.0]), [0.5, 0.5], "mirror edge runs the curve back");
        let stream = mat.uv_anims.iter().find(|a| a.target == UvTarget::Layer(0)).unwrap();
        assert_eq!(stream.offset(1.0, [0.0, 3.0]), [0.5, 3.0], "lerp drives only the masked X");
    }
}
