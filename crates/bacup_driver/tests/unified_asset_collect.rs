//! Native asset collection cases; raw rows replace the fake source handle.

mod unified_common;

use conversion_native::game::Game;
use std::path::{Path, PathBuf};

use unified_common::RecordingSink;
use bacup_driver::model::models::{AssetRef, ConversionContext, PluginPortRequest};
use bacup_driver::unified::UnifiedCtx;
use bacup_driver::unified::record::collect_assets::{resolve_and_expand_native_assets, resolve_native_asset_path};
use conversion_native::source_inventory::SourceAssetInventory;
use serde_json::{Value, json};

fn touch(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn request(root: &Path, source: &str) -> PluginPortRequest {
    PluginPortRequest::new(Game::from_str(source).unwrap(), Game::Fo4, vec![root.join("SeventySix.esm")], root.join("mods"))
}

fn ctx_for(request: &PluginPortRequest, conversion: ConversionContext) -> UnifiedCtx {
    let conversion = ConversionContext { source_game: request.source_game.as_str().into(), target_game: "fo4".into(), ..conversion };
    UnifiedCtx::new(conversion, request.source_plugins[0].clone())
}

fn expand(request: &PluginPortRequest, raw: &[Value], plugin: &Path, ctx: &mut UnifiedCtx, sink: &RecordingSink) -> Vec<AssetRef> {
    resolve_and_expand_native_assets(request, raw, plugin, ctx, None, &SourceAssetInventory::default(), sink).unwrap()
}

fn slashes(path: Option<&str>) -> Option<String> {
    path.map(|p| p.replace('\\', "/"))
}

fn logs(sink: &RecordingSink) -> Vec<String> {
    sink.events().iter().filter(|e| e["type"] == "log").map(|e| e["message"].as_str().unwrap().to_string()).collect()
}

fn sorted_by_path<'a>(assets: &'a [AssetRef], kind: &str, lower: bool) -> Vec<(String, &'a AssetRef)> {
    let mut rows: Vec<(String, &AssetRef)> = assets
        .iter()
        .filter(|a| a.asset_type == kind)
        .map(|a| {
            let path = a.source_path.replace('\\', "/");
            (if lower { path.to_lowercase() } else { path }, a)
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

#[test]
fn native_nif_inventory_returns_sorted_paths() {
    let dir = tempfile::tempdir().unwrap();
    let mesh_root = dir.path().join("Meshes");
    for rel in ["Actors/B.nif", "Actors/Nested/A.nif", "Actors/Nested/not-a-nif.txt", "Root.nif"] {
        touch(&mesh_root.join(rel), b"x");
    }
    let mut req = request(dir.path(), "fo76");
    req.options.convert_nifs = true;
    let mut ctx = ctx_for(
        &req,
        ConversionContext {
            source_data_dir: Some(dir.path().to_path_buf()),
            is_whole_plugin: true,
            conversion_workers: Some(4),
            ..Default::default()
        },
    );
    let assets = expand(&req, &[], &dir.path().join("source.esm"), &mut ctx, &RecordingSink::default());
    let paths: Vec<String> = assets
        .iter()
        .filter(|a| a.asset_type == "nif")
        .map(|a| PathBuf::from(a.resolved_path.clone().unwrap()).strip_prefix(&mesh_root).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(paths, ["Actors/B.nif", "Actors/Nested/A.nif", "Root.nif"]);
}

#[test]
fn havok_bundle_expansion_uses_workers_and_resolves_companions() {
    let dir = tempfile::tempdir().unwrap();
    let source_root = dir.path().join("source");
    let project = source_root.join("Meshes/Effects/Foo/Foo.hkx");
    let behavior = source_root.join("Meshes/Effects/Foo/Behaviors/Behavior.hkx");
    let animation = source_root.join("Meshes/Effects/Foo/Animations/Clip.hkx");
    for path in [&project, &behavior, &animation] {
        touch(path, b"hkx");
    }
    let plugin = source_root.join("SeventySix.esm");
    touch(&plugin, b"plugin");
    let mut req = request(dir.path(), "fo76");
    req.options.convert_havok = true;
    let mut ctx = ctx_for(&req, ConversionContext { conversion_workers: Some(4), ..Default::default() });
    ctx.source_extracted_dir = Some(source_root.clone());
    let raw = [json!({"asset_type": "behavior", "source_path": "Meshes/Effects/Foo/Foo.hkx"})];
    let expanded = expand(&req, &raw, &plugin, &mut ctx, &RecordingSink::default());

    let find = |path: &str| expanded.iter().find(|a| a.source_path == path).unwrap_or_else(|| panic!("missing {path}"));
    assert_eq!(slashes(find("Effects/Foo/Behaviors/Behavior.hkx").resolved_path.as_deref()), slashes(behavior.to_str()));
    assert_eq!(find("Effects/Foo/Animations/Clip.hkx").asset_type, "animation");
}

#[test]
fn additional_asset_roots_resolve_after_primary_with_stable_dedup() {
    let dir = tempfile::tempdir().unwrap();
    let primary = dir.path().join("extracted/fnv");
    let extra = dir.path().join("mod");
    let plugin = dir.path().join("merge/FalloutNV.esm");
    touch(&plugin, b"TES4");
    let primary_asset = primary.join("Meshes/clutter/shared.nif");
    let extra_only = extra.join("Sound/fx/extra_only.wav");
    touch(&primary_asset, b"fnv");
    touch(&extra.join("Meshes/clutter/shared.nif"), b"extra");
    touch(&extra_only, b"sound");

    let req = request(dir.path(), "fnv");
    let ctx = ctx_for(
        &req,
        ConversionContext {
            source_data_dir: Some(primary.clone()),
            additional_source_asset_roots: vec![
                extra.clone(),
                PathBuf::from(primary.to_string_lossy().to_uppercase()),
                extra.clone(),
            ],
            ..Default::default()
        },
    );
    let inventory = SourceAssetInventory::default();
    let resolve = |kind: &str, path: &str| resolve_native_asset_path(&req, kind, path, &plugin, &ctx, &inventory, &[]).unwrap();
    let (nif, nif_error) = resolve("nif", "Meshes/clutter/shared.nif");
    assert_eq!((slashes(nif.as_deref()), nif_error), (slashes(primary_asset.to_str()), None));
    let (wav, wav_error) = resolve("sound", "Sound/fx/extra_only.wav");
    assert_eq!((slashes(wav.as_deref()), wav_error), (slashes(extra_only.to_str()), None));
}

#[test]
fn native_asset_collection_adds_fo76_voice_music_and_sound_fx_trees() {
    let dir = tempfile::tempdir().unwrap();
    let source_dir = dir.path().join("source");
    let fuz = source_dir.join("sound/voice/seventysix.esm/npcf_fs_abbie/004e315f_1.fuz");
    touch(&fuz, b"fuz");
    touch(&source_dir.join("sound/voice/seventysix.esm/npcf_fs_abbie/004e315f_1.lip"), b"lip");
    let combat = source_dir.join("music/76/combat/mus_76_combat_finale.xwm");
    touch(&combat, b"combat");
    touch(&source_dir.join("music/76/combat/readme.txt"), b"not audio");
    let radio = source_dir.join("sound/fx/ui/pipboy/ui_pipboy_radio_static.wav");
    touch(&radio, b"radio");

    let mut req = request(dir.path(), "fo76");
    req.options.copy_sounds = true;
    let mut ctx = ctx_for(
        &req,
        ConversionContext {
            source_data_dir: Some(source_dir.clone()),
            output_plugin_name: "SeventySix.esm".into(),
            ..Default::default()
        },
    );
    let sink = RecordingSink::default();
    let assets = expand(&req, &[], &req.source_plugins[0], &mut ctx, &sink);

    let by_path = sorted_by_path(&assets, "sound", false);
    let names: Vec<&str> = by_path.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        names,
        [
            "Music/76/combat/mus_76_combat_finale.xwm",
            "Sound/FX/ui/pipboy/ui_pipboy_radio_static.wav",
            "Sound/Voice/SeventySix.esm/npcf_fs_abbie/004e315f_1.fuz",
        ]
    );
    let expect = [(&combat, "music_asset_tree"), (&radio, "sound_fx_asset_tree"), (&fuz, "voice_asset_tree")];
    for ((_, asset), (path, pass)) in by_path.iter().zip(expect) {
        assert_eq!(slashes(asset.resolved_path.as_deref()), slashes(path.to_str()));
        assert_eq!(asset.provenance.as_ref().unwrap().walker_pass, pass);
    }
    let messages = logs(&sink);
    assert!(messages.contains(&"Expanded 1 FO76 music asset(s) from Music".to_string()));
    assert!(messages.contains(&"Expanded 1 FO76 sound FX asset(s) from Sound/FX".to_string()));
}

#[test]
fn native_asset_collection_expands_characterasset_companion_nifs() {
    let dir = tempfile::tempdir().unwrap();
    let source_dir = dir.path().join("source");
    let assets_dir = source_dir.join("Meshes/Actors/GraftonMonster/CharacterAssets");
    touch(&assets_dir.join("skeleton.nif"), b"skeleton");
    let larm = assets_dir.join("graftonlarmreplace.nif");
    touch(&larm, b"larm");
    touch(&assets_dir.join("graftonllegreplace.nif"), b"lleg");
    touch(&source_dir.join("Meshes/Landscape/Rocks/conflictrock.nif"), b"landscape");

    let mut req = request(dir.path(), "fo76");
    req.options.convert_nifs = true;
    let mut ctx = ctx_for(&req, ConversionContext { source_data_dir: Some(source_dir.clone()), ..Default::default() });
    let raw = [json!({
        "asset_type": "nif",
        "source_path": "Actors/GraftonMonster/CharacterAssets/skeleton.nif",
        "source_form_key": "SeventySix.esm:000800",
        "source_record_signature": "RACE",
        "source_subrecord_sig": "MODL",
    })];
    let sink = RecordingSink::default();
    let assets = expand(&req, &raw, &req.source_plugins[0], &mut ctx, &sink);

    let by_path = sorted_by_path(&assets, "nif", true);
    let names: Vec<&str> = by_path.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        names,
        [
            "actors/graftonmonster/characterassets/graftonlarmreplace.nif",
            "actors/graftonmonster/characterassets/graftonllegreplace.nif",
            "actors/graftonmonster/characterassets/skeleton.nif",
        ]
    );
    let larm_ref = by_path[0].1;
    assert_eq!(slashes(larm_ref.resolved_path.as_deref()), slashes(larm.to_str()));
    assert_eq!(larm_ref.provenance.as_ref().unwrap().walker_pass, "character_assets");
    assert!(logs(&sink).contains(&"Expanded 2 CharacterAssets companion NIF(s)".to_string()));
}
