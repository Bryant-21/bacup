//! Builds the production record-track and driver objects without a conversion, so a seam that loses its wiring fails here, not in a full run.

use conversion_native::game::Game;
use bacup_driver::model::models::PluginPortRequest;
use bacup_driver::unified::driver::{NativeBackend, PackJob, UnifiedBackend, UnifiedOptions};
use bacup_driver::unified::events::PhaseFailures;
use bacup_driver::unified::record::track::{NativeRecordBodies, NativeSeams, RecordPhaseBodies, RecordSeams};
use bacup_driver::unified::signals::TrackSignals;

#[test]
fn production_record_bodies_and_seams_construct_and_resolve_resources() {
    let request = PluginPortRequest::new(Game::Fo76, Game::Fo4, Vec::new(), std::env::temp_dir());
    let seams = NativeSeams::default();
    let (signals, failures) = (TrackSignals::new(), PhaseFailures::new());
    let bodies = NativeRecordBodies::new(&request, &signals, &seams, &failures);
    assert!(!bodies.has_rust_run());

    let dirs = seams.face_resource_dirs().unwrap();
    assert!(dirs.face_resources.join("fnv_to_fo4_correspondence_male.npz").is_file());
    assert!(dirs.translation_maps.join("fo76_to_fo4.yaml").is_file());
    assert!(seams.resources_root().join("script_patches").is_dir());
}

#[test]
fn production_backend_dispatches_the_fo4_starfield_pack() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("data")).unwrap();
    let opts = UnifiedOptions { expanded_archives: false, ..UnifiedOptions::default() };
    let job = PackJob {
        sink_id: 0,
        mod_root: root.path(),
        mod_name: "Fallout4_SF",
        target_game: Game::Starfield,
        conversion_workers: None,
        opts: &opts,
    };
    let err = NativeBackend.pack(&job, &mut |_, _, _| {}).unwrap_err().to_string();
    assert!(err.contains("produced archive set"), "{err}");
}
