use std::sync::OnceLock;

use std::path::Path;

use renderer::Gpu;

// Concurrent Gpu::headless() calls in one process stall on this driver, so a test binary shares one device.
pub fn headless_gpu() -> Option<Gpu> {
    static GPU: OnceLock<Option<Gpu>> = OnceLock::new();
    GPU.get_or_init(|| match Gpu::headless() {
        Ok(gpu) => Some(gpu),
        Err(err) => {
            eprintln!("skipping GPU test: {err}");
            None
        }
    })
    .clone()
}

/// `MK_BLESS=1` writes the render over its golden instead of comparing.
#[allow(dead_code)]
pub fn bless(golden: &Path, actual: &image::RgbaImage) -> bool {
    if std::env::var_os("MK_BLESS").is_none() {
        return false;
    }
    actual.save(golden).unwrap();
    eprintln!("blessed {}", golden.display());
    true
}

#[test]
fn headless_gpu_is_created_or_skipped() {
    let _ = headless_gpu();
}
