//! `starfield:fo4` pack-in flattening on a re-latticed regen output, without a regen: loads the plugin, runs
//! `starfield_packins::flatten_placed_packins` and saves a copy for `modkit esp check-errors`.
//!
//! cargo run -p conversion_native --release --example starfield_packin_probe -- <in Starfield.esm> <out.esm>

use esp_authoring_core::plugin_runtime::{plugin_handle_load_no_py, plugin_handle_save_no_py};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output] = args.as_slice() else { panic!("usage: <in Starfield.esm> <out.esm>") };
    let handle = plugin_handle_load_no_py(input, Some("fo4"), None, None, true).unwrap();
    let mut ids = conversion_native::window_ids::WindowIds::new(handle, None, "Starfield.esm").unwrap();
    let mut converter_ids = conv_core::converter_ids::ConverterIds::shipped("Starfield.esm");
    let report = conversion_native::starfield_packins::flatten_placed_packins(handle, &mut ids, &mut converter_ids, "Starfield.esm").unwrap();
    println!("{}", report.summary());
    plugin_handle_save_no_py(handle, output).unwrap();
    println!("saved {output}");
}
