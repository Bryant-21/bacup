//! Text and path rules of lane C: font and token markup, model path canonicalisation, skip-havok MISC
//! statics, emote idles, boss sound paths.

use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, Warning, World};

use super::fields::{edit, Entry, FO76_MASTER};
use super::lane_c::{eid, plugin_name, set_text, text, to_u32};

const MODEL_EXTENSIONS: &[&str] = &[".nif", ".hkx", ".kf", ".egm", ".egt"];
const KNOWN_ASSET_PREFIXES: &[&str] = &["fo76", "fnv", "fo3", "fo4", "skyrim", "skyrimse", "starfield", "oblivion"];
const STATIC_MODEL_PREFIX: &str = "BACUP_Static";
const FO76_XALG_SKIP_HAVOK_ON_LOAD: u32 = 0x0000_0001;
const FONT_ALIAS_REPLACEMENTS: [(&str, &str); 3] = [("$Typewriter_Font", "$Terminal_Font"), ("$76HandwrittenNeat_Font", "$HandwrittenFont"), ("$76HandwrittenIlliterate", "$HandwrittenFont")];
/// FO76 numeric tokens a script fills digit by digit in FO4 (which only substitutes a form's name).
const DIGIT_TEXT_TOKENS: [(&str, usize); 2] = [("StoredCandy", 5), ("PlayerCandy", 5)];
const LOOP_CULL_WEAPONS_EVENT: &str = "dyn_ActivationLoopCullWeapons";
const CULL_WEAPONS_EVENT: &str = "dyn_ActivationCullWeapons";
// No graph at these FO4 paths routes the FO76 looping cull event; the FO76-native graphs do.
const GRAPHS_WITHOUT_LOOP_CULL_ROUTE: [&str; 2] = ["actors\\character\\behaviors\\raiderrootbehavior.hkx", "actors\\powerarmor\\behaviors\\powerarmorbehavior.hkx"];

pub fn canonical_model_path(path: &str) -> Option<String> {
    let mut n = path.trim().trim_matches('\0').replace('\\', "/");
    n = n.trim_start_matches('/').split('/').map(str::trim).collect::<Vec<_>>().join("/");
    if n.is_empty() || n.eq_ignore_ascii_case("none") || n.contains(':') || n.starts_with("0x") || n.starts_with("0X") {
        return None;
    }
    let lower = n.to_ascii_lowercase();
    if !MODEL_EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) {
        return None;
    }
    if n.len() >= 5 && n[..5].eq_ignore_ascii_case("data/") {
        n = n[5..].to_string();
    }
    if n.len() >= 7 && n[..7].eq_ignore_ascii_case("meshes/") {
        n = n[7..].to_string();
    }
    let first = n.split('/').next().unwrap_or_default();
    if KNOWN_ASSET_PREFIXES.iter().any(|p| first.eq_ignore_ascii_case(p)) {
        n = n.split_once('/').map(|(_, rest)| rest.to_string()).unwrap_or_default();
    }
    Some(n.replace('/', "\\"))
}

fn rewrite_texts(c: &mut Cand, f: impl Fn(&str) -> Option<String>) {
    edit(c, |entries| {
        for e in entries.iter_mut() {
            if let Some(new) = text(e).and_then(|t| f(&t)) {
                set_text(e, &new);
            }
        }
    });
}

pub fn normalize_model_paths(_: &World, c: &mut Cand) -> Outcome {
    rewrite_texts(c, |path| canonical_model_path(path).filter(|out| out != path.trim().trim_matches('\0')));
    Outcome::KEEP
}

fn rewritten_font_aliases(text: &str) -> Option<String> {
    FONT_ALIAS_REPLACEMENTS.iter().any(|(s, _)| text.contains(s)).then(|| FONT_ALIAS_REPLACEMENTS.iter().fold(text.to_string(), |t, (s, r)| t.replace(s, r)))
}

/// FO76 `<Token=Label>` is FO4's `<Token.Name=Label>`; digit tokens expand to one token per digit.
fn rewritten_tokens(text: &str) -> Option<String> {
    if !text.contains("<Token=") {
        return None;
    }
    let mut out = text.to_string();
    for (label, digits) in DIGIT_TEXT_TOKENS {
        let expanded: String = (1..=digits).map(|d| format!("<Token.Name={label}{d}>")).collect();
        out = out.replace(&format!("<Token={label}>"), &expanded);
    }
    Some(out.replace("<Token=", "<Token.Name="))
}

pub fn rewritten_text_markup(text: &str) -> Option<String> {
    match rewritten_font_aliases(text) {
        Some(fonts) => Some(rewritten_tokens(&fonts).unwrap_or(fonts)),
        None => rewritten_tokens(text),
    }
}

pub fn rewrite_fo76_font_aliases_in_record(_: &World, c: &mut Cand) -> Outcome {
    rewrite_texts(c, rewritten_text_markup);
    Outcome::KEEP
}

pub fn route_skip_havok_misc_to_static_model(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"MISC" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let Some(xalg) = f.iter().find(|e| e.is(b"XALG")).and_then(to_u32) else { return };
        if xalg & FO76_XALG_SKIP_HAVOK_ON_LOAD == 0 {
            return;
        }
        let Some(model) = f.iter().find(|e| e.is(b"MODL")).and_then(|e| (e.kind == conv_translate::default::Kind::Str).then(|| text(e)).flatten()) else { return };
        let Some(canonical) = canonical_model_path(&model) else { return };
        if canonical.eq_ignore_ascii_case("Props\\Quest\\Explosive01.nif") {
            return;
        }
        let source = canonical.strip_prefix(&format!("{STATIC_MODEL_PREFIX}\\")).unwrap_or(&canonical).replace('\\', "/");
        let record_model = format!("{STATIC_MODEL_PREFIX}/{source}").replace('/', "\\");
        if let Some(e) = f.iter_mut().find(|e| e.is(b"MODL")) {
            *e = Entry::str(b"MODL", &record_model);
        }
    });
    Outcome::KEEP
}

pub fn misc_static_model_variant(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"MISC" {
        return Outcome::KEEP;
    }
    let variant = edit(c, |f| {
        let xalg = f.iter().find(|e| e.is(b"XALG")).and_then(to_u32)?;
        if xalg & FO76_XALG_SKIP_HAVOK_ON_LOAD == 0 {
            return None;
        }
        let model = f.iter().find(|e| e.is(b"MODL")).and_then(|e| (e.kind == conv_translate::default::Kind::Str).then(|| text(e)).flatten())?;
        let canonical = canonical_model_path(&model)?;
        if canonical.eq_ignore_ascii_case("Props\\Quest\\Explosive01.nif") {
            return None;
        }
        let source = canonical.strip_prefix(&format!("{STATIC_MODEL_PREFIX}\\")).unwrap_or(&canonical).replace('\\', "/");
        let json = |s: String| serde_json::Value::String(s).to_string();
        Some(format!("{{\"source_path\":{},\"output_subpath\":{}}}", json(format!("Meshes/{source}")), json(format!("Meshes/{STATIC_MODEL_PREFIX}/{source}"))))
    });
    if let Some(message) = variant {
        c.decisions.push(conv_translate::world::Decision { kind: "fo76_misc_static_model_variant", message });
    }
    Outcome::KEEP
}

fn zstr_values(f: &[Entry], sig: &[u8; 4]) -> Vec<Option<String>> {
    f.iter().filter(|e| e.is(sig)).map(|e| (e.kind == conv_translate::default::Kind::Str).then(|| text(e)).flatten()).collect()
}

pub fn adapt_emote_idle(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"IDLE" || !plugin_name(world, c.rec.key).eq_ignore_ascii_case(FO76_MASTER) {
        return Outcome::KEEP;
    }
    let stem = match (c.rec.key.local, eid(c).as_deref()) {
        (0x3AC5F1, Some("Emote_Wave1Anim")) => "Wave",
        (0x4786D8, Some("Emote_Salute1Anim")) => "Salute",
        _ => {
            remap_unrouted_loop_cull_event(c);
            return Outcome::KEEP;
        }
    };
    let expected_file = format!("$(Subgraph)\\{stem}.hkx");
    let (mut event, mut file, mut graph) = (false, false, false);
    let f = super::fields::take(c);
    for e in &f {
        let Some(t) = (e.kind == conv_translate::default::Kind::Str).then(|| text(e)).flatten() else { continue };
        match &e.sig {
            b"ENAM" => event = t.eq_ignore_ascii_case(LOOP_CULL_WEAPONS_EVENT),
            b"GNAM" => file = t.eq_ignore_ascii_case(&expected_file),
            b"DNAM" => graph = t.eq_ignore_ascii_case("actors\\Character\\Behaviors\\RaiderRootBehavior.hkx"),
            _ => {}
        }
    }
    super::fields::put(c, f);
    if !(event && file && graph) {
        c.rec.warnings.push(Warning::new("emote IDLE source route changed; no FO4 playback rewrite", ""));
        return Outcome::KEEP;
    }
    edit(c, |f| {
        for e in f.iter_mut() {
            match &e.sig {
                b"ENAM" => *e = Entry::str(b"ENAM", CULL_WEAPONS_EVENT),
                b"GNAM" => *e = Entry::str(b"GNAM", &format!("Actors\\Character\\Animations\\B21\\Emotes\\{stem}.hkx")),
                _ => {}
            }
        }
    });
    Outcome::KEEP
}

fn remap_unrouted_loop_cull_event(c: &mut Cand) {
    edit(c, |f| {
        let unrouted = zstr_values(f, b"DNAM").into_iter().flatten().any(|t| {
            let path = t.replace('/', "\\");
            GRAPHS_WITHOUT_LOOP_CULL_ROUTE.iter().any(|g| path.eq_ignore_ascii_case(g))
        });
        if !unrouted {
            return;
        }
        for e in f.iter_mut().filter(|e| e.is(b"ENAM")) {
            if e.kind == conv_translate::default::Kind::Str && text(e).is_some_and(|t| t.eq_ignore_ascii_case(LOOP_CULL_WEAPONS_EVENT)) {
                *e = Entry::str(b"ENAM", CULL_WEAPONS_EVENT);
            }
        }
    });
}

pub fn normalize_boss_sound_paths(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"SNDR" || !plugin_name(world, c.rec.key).eq_ignore_ascii_case(FO76_MASTER) {
        return Outcome::KEEP;
    }
    let local = c.rec.key.local;
    let (editor_id, prefix, count) = match local {
        0x55DBC9 => ("NPCWendigoColossusVomit", "npc_wendigocolossus_vomit_", 6),
        0x67F0A2 => ("NPCUltraciteAbominationBelchLayerA", "npc_ultracite_abomination_belch_", 2),
        _ => return Outcome::KEEP,
    };
    if eid(c).as_deref() != Some(editor_id) {
        return Outcome::KEEP;
    }
    let f = super::fields::take(c);
    let paths: Vec<String> = zstr_values(&f, b"ANAM").into_iter().flatten().collect();
    super::fields::put(c, f);
    let expected: Vec<String> = (1..=count)
        .map(|i| if local == 0x55DBC9 { format!("data\\sound\\fx\\npc\\wendigocolossus\\{prefix}{i:02}.wav") } else { format!("sound\\fx\\npc\\ultraciteabomination\\{prefix}{i:02}_layera.wav") })
        .collect();
    if paths.len() != count || !paths.iter().zip(&expected).all(|(p, x)| p.replace('/', "\\").to_ascii_lowercase() == *x) {
        c.rec.warnings.push(Warning::new("nuclear boss SNDR source paths changed; XWM repair skipped", ""));
        return Outcome::KEEP;
    }
    edit(c, |f| {
        for e in f.iter_mut().filter(|e| e.is(b"ANAM") && e.kind == conv_translate::default::Kind::Str) {
            let path = text(e).unwrap();
            *e = Entry::str(b"ANAM", &format!("{}.xwm", &path[..path.len() - 4]));
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_paths_and_markup() {
        assert_eq!(canonical_model_path(r"Meshes\fo76\Landscape\Trees\Tree.nif").as_deref(), Some(r"Landscape\Trees\Tree.nif"));
        assert_eq!(canonical_model_path(r"textures\x.dds"), None);
        assert_eq!(rewritten_text_markup("<font face='$Typewriter_Font'><Token=StoredCandy>").as_deref(), Some("<font face='$Terminal_Font'><Token.Name=StoredCandy1><Token.Name=StoredCandy2><Token.Name=StoredCandy3><Token.Name=StoredCandy4><Token.Name=StoredCandy5>"));
        assert_eq!(rewritten_text_markup("plain"), None);
    }
}
