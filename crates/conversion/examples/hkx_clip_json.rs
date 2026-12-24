//! Dump a Havok animation as per-frame named bone transforms (havok_extract_clip JSON), for offline skinning checks.
//! cargo run -p conversion_native --example hkx_clip_json -- <clip.hkx> <skeleton.hkx> <out.json>

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let xml = |path: &str| havok_native::api::havok_hkx_to_xml(&std::fs::read(path).unwrap()).unwrap();
    let clip = havok_native::api::havok_extract_clip(&xml(&args[1]), Some(&xml(&args[2]))).unwrap();
    std::fs::write(&args[3], clip).unwrap();
}
