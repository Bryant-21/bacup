//! One hardware line for the top of a conversion log. Hardware only: no user names or paths.

use sysinfo::System;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Python's `round()` (half to even) of a byte count in GiB.
fn gb(bytes: u64) -> u64 {
    let value = bytes as f64 / GIB;
    let floor = value.floor();
    let diff = value - floor;
    let up = diff > 0.5 || (diff == 0.5 && floor % 2.0 != 0.0);
    (if up { floor + 1.0 } else { floor }) as u64
}

fn cpu_name(sys: &System) -> String {
    let brand = sys
        .cpus()
        .first()
        .map(|cpu| cpu.brand().split_whitespace().collect::<Vec<_>>().join(" "));
    match brand {
        Some(name) if !name.is_empty() => name,
        _ => "unknown CPU".to_string(),
    }
}

fn cores() -> String {
    let threads = std::thread::available_parallelism().map_or(0, |n| n.get());
    match System::physical_core_count() {
        Some(physical) if physical > 0 => format!("{physical}C/{threads}T"),
        _ => format!("{threads}T"),
    }
}

fn ram(sys: &System) -> String {
    format!("RAM {} GB ({} GB free)", gb(sys.total_memory()), gb(sys.available_memory()))
}

/// Display adapters other than the Microsoft basic driver, as "name (N GB) driver X".
#[cfg(windows)]
pub fn gpus() -> Vec<String> {
    registry::display_adapters()
}

#[cfg(not(windows))]
pub fn gpus() -> Vec<String> {
    Vec::new()
}

pub fn system_summary(workers: Option<u32>, output_drive: Option<&str>) -> String {
    summary_from(&gpus(), workers, output_drive)
}

/// `system_summary` with the GPU probe result supplied (empty means "unknown").
pub fn summary_from(gpu_lines: &[String], workers: Option<u32>, output_drive: Option<&str>) -> String {
    let mut sys = System::new();
    sys.refresh_memory();
    sys.refresh_cpu_all();
    let os_name = format!(
        "{} {} {}",
        System::name().unwrap_or_default(),
        System::os_version().unwrap_or_default(),
        System::kernel_version().unwrap_or_default()
    );
    let mut parts = vec![os_name, format!("{} ({})", cpu_name(&sys), cores()), ram(&sys)];
    if gpu_lines.is_empty() {
        parts.push("GPU unknown".to_string());
    } else {
        parts.extend(gpu_lines.iter().map(|gpu| format!("GPU {gpu}")));
    }
    if let Some(drive) = output_drive.filter(|d| !d.is_empty()) {
        parts.push(format!("output on {drive}"));
    }
    if let Some(workers) = workers.filter(|w| *w > 0) {
        parts.push(format!("workers {workers}"));
    }
    format!("System: {}", parts.join(" | "))
}

#[cfg(windows)]
mod registry {
    use super::gb;
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
    };

    const DISPLAY_CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    const REG_SZ: u32 = 1;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn open(parent: HKEY, path: &str) -> Option<HKEY> {
        let mut key: HKEY = null_mut();
        // SAFETY: path is NUL-terminated and key is a valid out pointer.
        let status = unsafe { RegOpenKeyExW(parent, wide(path).as_ptr(), 0, KEY_READ, &mut key) };
        (status == 0).then_some(key)
    }

    fn query(key: HKEY, name: &str) -> Option<(u32, Vec<u8>)> {
        let name = wide(name);
        let mut kind = 0u32;
        let mut size = 0u32;
        // SAFETY: standard two-call size query; the buffer is sized from the first call.
        unsafe {
            if RegQueryValueExW(key, name.as_ptr(), null_mut(), &mut kind, null_mut(), &mut size) != 0 {
                return None;
            }
            let mut data = vec![0u8; size as usize];
            if RegQueryValueExW(key, name.as_ptr(), null_mut(), &mut kind, data.as_mut_ptr(), &mut size) != 0 {
                return None;
            }
            data.truncate(size as usize);
            Some((kind, data))
        }
    }

    fn string_value(key: HKEY, name: &str) -> Option<String> {
        let (kind, data) = query(key, name)?;
        if kind != REG_SZ {
            return None;
        }
        let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string())
    }

    /// Little-endian integer from the first 8 bytes (DWORD or QWORD).
    fn number_value(key: HKEY, name: &str) -> Option<u64> {
        let (_, data) = query(key, name)?;
        let mut bytes = [0u8; 8];
        let n = data.len().min(8);
        bytes[..n].copy_from_slice(&data[..n]);
        Some(u64::from_le_bytes(bytes))
    }

    pub(super) fn display_adapters() -> Vec<String> {
        let Some(root) = open(HKEY_LOCAL_MACHINE, DISPLAY_CLASS) else {
            return Vec::new();
        };
        let mut gpus = Vec::new();
        let mut index = 0u32;
        loop {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            // SAFETY: buf/len describe a valid writable buffer.
            let status = unsafe {
                RegEnumKeyExW(root, index, buf.as_mut_ptr(), &mut len, null_mut(), null_mut(), null_mut(), null_mut())
            };
            if status != 0 {
                break;
            }
            index += 1;
            let name = String::from_utf16_lossy(&buf[..len as usize]);
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let Some(key) = open(root, &name) else { continue };
            if let Some(desc) = string_value(key, "DriverDesc") {
                let lowered = desc.to_lowercase();
                if !(lowered.contains("basic") && lowered.contains("microsoft")) {
                    let vram = ["HardwareInformation.qwMemorySize", "HardwareInformation.MemorySize"]
                        .iter()
                        .find_map(|value| number_value(key, value));
                    let driver = string_value(key, "DriverVersion").unwrap_or_default();
                    let mut parts = vec![desc];
                    if let Some(vram) = vram.filter(|v| *v > 0) {
                        parts.push(format!("({} GB)", gb(vram)));
                    }
                    if !driver.is_empty() {
                        parts.push(format!("driver {driver}"));
                    }
                    gpus.push(parts.join(" "));
                }
            }
            // SAFETY: key was opened above.
            unsafe { RegCloseKey(key) };
        }
        // SAFETY: root was opened above.
        unsafe { RegCloseKey(root) };
        gpus
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_is_one_ascii_line_with_hardware_and_run_settings() {
        let line = summary_from(&["Test GPU (8 GB)".to_string()], Some(4), Some("nvme"));
        assert!(line.starts_with("System: "));
        assert!(!line.contains('\n'));
        assert!(line.contains(" RAM ") && line.contains(" GPU "));
        assert!(line.ends_with("output on nvme | workers 4"));
    }
}
