use std::path::PathBuf;

/// Path to a named fixture file in this directory; the file may not exist.
pub fn fixture_plugin(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("conversion")
        .join("test_fixtures")
        .join(name)
}
