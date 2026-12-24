//! Which kind of drive a path lives on. Conversion is heavy random I/O, so a hard drive or a
//! network share makes it many times slower.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Nvme,
    Ssd,
    Hdd,
    Network,
    Unknown,
}

impl DriveKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DriveKind::Nvme => "nvme",
            DriveKind::Ssd => "ssd",
            DriveKind::Hdd => "hdd",
            DriveKind::Network => "network",
            DriveKind::Unknown => "unknown",
        }
    }
}

/// Walks up to the nearest existing ancestor first.
pub fn drive_kind(path: &Path) -> DriveKind {
    platform::drive_kind(path)
}

pub fn slow_drive_warnings(paths: &[(&str, Option<&Path>)]) -> Vec<String> {
    slow_drive_warnings_with(paths, drive_kind)
}

pub fn slow_drive_warnings_with(
    paths: &[(&str, Option<&Path>)],
    classify: impl Fn(&Path) -> DriveKind,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for (label, path) in paths {
        let Some(path) = path else { continue };
        match classify(path) {
            DriveKind::Hdd => warnings.push(format!(
                "{label} is on a hard drive (HDD): {}. Conversion reads and writes hundreds of thousands of \
                 small files and will be many times slower than on an SSD.",
                path.display()
            )),
            DriveKind::Network => warnings.push(format!(
                "{label} is on a network drive: {}. Conversion will be many times slower than on a local SSD.",
                path.display()
            )),
            _ => {}
        }
    }
    warnings
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
        GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    use super::DriveKind;

    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const STORAGE_DEVICE_PROPERTY: u32 = 0;
    const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: u32 = 7;
    const BUS_TYPE_NVME: u32 = 17;
    /// `STORAGE_DEVICE_DESCRIPTOR.BusType`
    const BUS_TYPE_OFFSET: usize = 28;
    const DRIVE_REMOTE: u32 = 4;

    #[repr(C)]
    struct PropertyQuery {
        property_id: u32,
        query_type: u32,
        extra: [u8; 4],
    }

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn query(handle: HANDLE, property_id: u32, size: usize) -> Option<Vec<u8>> {
        let request = PropertyQuery {
            property_id,
            query_type: 0,
            extra: [0; 4],
        };
        let mut out = vec![0u8; size];
        let mut returned = 0u32;
        // SAFETY: `request` and `out` outlive the call and the sizes passed match them.
        let ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&request as *const PropertyQuery).cast(),
                std::mem::size_of::<PropertyQuery>() as u32,
                out.as_mut_ptr().cast(),
                size as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        (ok != 0).then(|| {
            out.truncate(returned as usize);
            out
        })
    }

    fn resolve(path: &Path) -> Option<PathBuf> {
        let mut target = path;
        while !source_vfs::exists(&target) {
            target = target.parent()?;
        }
        let resolved = std::fs::canonicalize(target).ok()?;
        let text = resolved.to_string_lossy();
        // canonicalize returns verbatim paths; the Win32 volume calls want the plain form.
        let plain = if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else {
            text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
        };
        Some(PathBuf::from(plain))
    }

    pub fn drive_kind(path: &Path) -> DriveKind {
        let Some(resolved) = resolve(path) else {
            return DriveKind::Unknown;
        };
        let target = wide(resolved.as_os_str());
        let mut root = [0u16; 260];
        // SAFETY: buffer length is passed as the capacity.
        if unsafe { GetVolumePathNameW(target.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0
        {
            return DriveKind::Unknown;
        }
        let root_wide: Vec<u16> = root
            .iter()
            .copied()
            .take_while(|&c| c != 0)
            .chain(std::iter::once(0))
            .collect();
        let root_text = from_wide(&root_wide);
        // SAFETY: `root_wide` is NUL-terminated.
        if unsafe { GetDriveTypeW(root_wide.as_ptr()) } == DRIVE_REMOTE
            || root_text.starts_with(r"\\")
        {
            return DriveKind::Network;
        }

        let mut volume = [0u16; 64];
        // SAFETY: `root_wide` is NUL-terminated and the buffer length is passed as the capacity.
        if unsafe {
            GetVolumeNameForVolumeMountPointW(
                root_wide.as_ptr(),
                volume.as_mut_ptr(),
                volume.len() as u32,
            )
        } == 0
        {
            return DriveKind::Unknown;
        }
        let volume_name = from_wide(&volume);
        let volume_path = wide(OsStr::new(volume_name.trim_end_matches('\\')));

        // SAFETY: `volume_path` is NUL-terminated; a zero-access open only queries the device.
        let handle = unsafe {
            CreateFileW(
                volume_path.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return DriveKind::Unknown;
        }

        let kind = classify_device(handle);
        // SAFETY: `handle` was opened above and is closed exactly once.
        unsafe { CloseHandle(handle) };
        kind
    }

    fn classify_device(handle: HANDLE) -> DriveKind {
        let is_nvme = query(handle, STORAGE_DEVICE_PROPERTY, 1024).is_some_and(|device| {
            device.len() >= BUS_TYPE_OFFSET + 4
                && u32::from_le_bytes(
                    device[BUS_TYPE_OFFSET..BUS_TYPE_OFFSET + 4]
                        .try_into()
                        .unwrap(),
                ) == BUS_TYPE_NVME
        });
        if is_nvme {
            return DriveKind::Nvme;
        }
        match query(handle, STORAGE_DEVICE_SEEK_PENALTY_PROPERTY, 12) {
            Some(seek) if seek.len() >= 9 => {
                if seek[8] != 0 {
                    DriveKind::Hdd
                } else {
                    DriveKind::Ssd
                }
            }
            _ => DriveKind::Unknown,
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    use super::DriveKind;

    pub fn drive_kind(_path: &Path) -> DriveKind {
        DriveKind::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn only_hard_drives_and_network_shares_warn() {
        let kinds = |path: &Path| match path.file_name().and_then(|n| n.to_str()) {
            Some("hdd") => DriveKind::Hdd,
            Some("net") => DriveKind::Network,
            Some("fast") => DriveKind::Nvme,
            Some("sata") => DriveKind::Ssd,
            _ => DriveKind::Unknown,
        };
        let hdd = PathBuf::from("hdd");
        let net = PathBuf::from("net");
        let fast = PathBuf::from("fast");
        let sata = PathBuf::from("sata");
        let odd = PathBuf::from("odd");
        let paths: [(&str, Option<&Path>); 6] = [
            ("hdd", Some(&hdd)),
            ("net", Some(&net)),
            ("fast", Some(&fast)),
            ("sata", Some(&sata)),
            ("odd", Some(&odd)),
            ("unset", None),
        ];

        let warnings = slow_drive_warnings_with(&paths, kinds);

        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].starts_with("hdd is on a hard drive (HDD)"));
        assert!(warnings[1].starts_with("net is on a network drive"));
    }

    #[test]
    fn probe_classifies_a_real_local_path_and_paths_not_created_yet() {
        let dir = std::env::temp_dir().join(format!("b1b_drive_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let kind = drive_kind(&dir);
        assert!(matches!(
            kind,
            DriveKind::Nvme | DriveKind::Ssd | DriveKind::Hdd | DriveKind::Unknown
        ));
        assert_eq!(drive_kind(&dir.join("not").join("created")), kind);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
