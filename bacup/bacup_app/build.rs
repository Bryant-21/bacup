fn main() {
    #[cfg(windows)]
    {
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
        let icon = std::path::Path::new(&dir).join("../../resource/icons/modbox21-converter.ico");
        let manifest = std::path::Path::new(&dir).join("../../creation-lib-rs/crates/ui_kit/assets/dpi_aware.manifest");
        println!("cargo:rerun-if-changed={}", icon.display());
        println!("cargo:rerun-if-changed={}", manifest.display());
        let path = |p: &std::path::Path| p.display().to_string().replace('\\', "/");
        let rc = std::path::Path::new(&std::env::var("OUT_DIR").expect("cargo sets OUT_DIR")).join("icon.rc");
        std::fs::write(&rc, format!("1 ICON \"{}\"\n1 24 \"{}\"\n", path(&icon), path(&manifest))).expect("write icon.rc");
        embed_resource::compile(&rc, embed_resource::NONE).manifest_required().expect("embed icon and manifest");
    }
}
