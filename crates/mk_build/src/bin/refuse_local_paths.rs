//! `cargo run -q --release -p mk_build --bin refuse_local_paths -- <file or folder>...`: the ship scripts' last check.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use mk_build::local_paths::{build_roots, refuse_local_paths};

fn main() -> ExitCode {
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if paths.is_empty() {
        eprintln!("usage: refuse_local_paths <file or folder>...");
        return ExitCode::from(2);
    }
    match refuse_local_paths(&paths, &build_roots(Path::new(env!("CARGO_MANIFEST_DIR")))) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
