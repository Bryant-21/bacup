//! Every distinct FO76 main-menu video (`Data\Video\MainMenuLoop.bk2`) Steam has shipped. Bethesda replaces it
//! each season; an older one can be downloaded from its Steam manifest and converted in place of the installed one.

pub const STEAM_APP: u32 = 1151340;
pub const STEAM_DEPOT: u32 = 1151343;
pub const PATH_IN_DEPOT: &str = "Data/Video/MainMenuLoop.bk2";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuVideo {
    /// First and last day a public build carried this exact file (`None` = still current).
    pub first_seen: &'static str,
    pub last_seen: Option<&'static str>,
    /// The earliest manifest of [`STEAM_DEPOT`] holding this file.
    pub manifest: u64,
    pub size: u64,
    /// Lowercase hex SHA-1 from the manifest.
    pub sha1: &'static str,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub seconds: f32,
    pub note: Option<&'static str>,
}

impl MenuVideo {
    /// MB is MiB, as Windows shows sizes.
    pub fn summary(&self) -> String {
        let seconds = self.seconds.round() as u32;
        format!(
            "{}p · {} fps · {}:{:02} · {} MB",
            self.height,
            self.fps,
            seconds / 60,
            seconds % 60,
            (self.size as f64 / (1 << 20) as f64).round()
        )
    }
}

#[allow(clippy::too_many_arguments)]
const fn video(
    first_seen: &'static str,
    last_seen: &'static str,
    manifest: u64,
    size: u64,
    sha1: &'static str,
    width: u32,
    height: u32,
    fps: f32,
    seconds: f32,
) -> MenuVideo {
    MenuVideo { first_seen, last_seen: Some(last_seen), manifest, size, sha1, width, height, fps, seconds, note: None }
}

/// The 2021-09-08 video, preselected in BACUP's picker.
pub const RECOMMENDED: u64 = 1608271094953765508;

pub const MENU_VIDEOS: [MenuVideo; 25] = [
    MenuVideo { note: Some("Steam launch"), ..video("2020-04-14", "2020-10-15", 4920367627857187076, 131699024, "580c5e9b8943639c78b2ebab97b9af619eb476e1", 1920, 1080, 30.0, 29.9) },
    video("2020-11-24", "2021-05-25", 8435624485713034055, 91038168, "db381af067b4c3a11c663f902949135a1231e7fc", 1920, 1080, 30.0, 58.5),
    video("2021-07-07", "2021-08-12", 303323225605708341, 115464056, "005e608cc2c74d4514313d038d3fa8d13ad7510a", 1920, 1080, 30.0, 74.2),
    MenuVideo { note: Some("Recommended; also shipped 2023-02-28 to 2023-04-18"), ..video("2021-09-08", "2021-10-19", 1608271094953765508, 151529328, "27d521166f051e6386921ba5303de2825a108d9b", 1920, 1080, 29.97, 97.4) },
    video("2021-12-08", "2021-12-08", 6593855012035705580, 150818236, "ff6636f0e3c217d64ead2c8a32477be3dc362237", 1920, 1080, 30.0, 97.0),
    video("2022-03-01", "2022-04-12", 5748844950772780282, 148278136, "1abc7d3cdbc8914a34d04372de6d40467719b954", 1920, 1080, 30.0, 95.3),
    video("2022-06-14", "2022-07-26", 6237617493207224306, 149466908, "754358aea42c8ecf6853709e6b30c05a35474704", 1920, 1080, 30.0, 96.1),
    video("2022-09-13", "2022-10-27", 6953768348915792768, 165848624, "ae09caae785d89852c9a59053cb3fcb8aacf01c4", 1920, 1080, 30.0, 106.6),
    video("2022-12-06", "2022-12-06", 4405639048963353995, 107628096, "51ae87ec68f928751bae62190595ebdee16e59ed", 1920, 1080, 30.0, 69.2),
    video("2023-01-24", "2023-01-30", 2267336312618705431, 134614692, "61a945d63a1de9ae0b2fe8b4497931c268a5ff1b", 1920, 1080, 59.94, 69.2),
    video("2023-06-20", "2023-07-18", 8592056837190337303, 409221608, "71ad49e06b1156c32d650712e13afe23a95ee313", 3840, 2160, 60.0, 85.2),
    video("2023-08-22", "2023-10-10", 34844935523002897, 449221996, "d5d371c2986617b240587a52b48d0b513d1ec93f", 3840, 2160, 60.0, 93.6),
    video("2023-12-05", "2024-02-06", 7329542637189949232, 402181592, "6b811b9d6367e5ff46562a1f7a966a618d5777b1", 3840, 2160, 59.94, 83.8),
    video("2024-03-26", "2024-05-09", 6851707939146683247, 284773760, "dbade7973b2e40d78d8b86edf08c4c66ff6aae13", 3840, 2160, 60.0, 113.9),
    video("2024-06-12", "2024-07-30", 4377377347808399657, 580587348, "8c1e88a0fb7366936279784561b90855b57683f2", 3840, 2160, 60.0, 121.0),
    video("2024-09-03", "2024-10-22", 761760406587211302, 597936480, "160334607127a6e8d5ee903c2d4c8f244114de41", 3840, 2160, 30.0, 124.6),
    video("2024-12-03", "2025-01-21", 4901358112456376468, 558667644, "a20eac261fdea3786cd6890fd18a4e5669f4648a", 3840, 2160, 60.0, 116.4),
    video("2025-03-18", "2025-05-06", 2332344697213519954, 509332832, "a24cbd72fb5e72123fc20ad2cf178b46388584dd", 3840, 2160, 59.94, 106.1),
    video("2025-06-03", "2025-07-10", 4170318855164977290, 525430204, "1cf65868d848a29181a310928dd7d730b94bfb15", 3840, 2160, 59.94, 109.5),
    video("2025-09-02", "2025-10-21", 8186635597873113117, 450581268, "489e56fdcb835b09b4383a16c672b25335fe9b7b", 3840, 2160, 60.0, 93.9),
    video("2025-12-02", "2026-02-09", 6298358764529458263, 457379860, "5bb95f9f8c7f6683b642c21c57505fab5675cb91", 3840, 2160, 60.0, 95.3),
    video("2026-03-03", "2026-04-28", 3424252608359980730, 496745304, "639a8208ad4e3ff24bd3434445dc8120559f4384", 3840, 2160, 60.0, 103.5),
    video("2026-06-02", "2026-07-21", 6151839743865656325, 527306768, "28244683d2569c0bbc9b2f6ebfcc7806711cee49", 3840, 2160, 60.0, 109.8),
    video("2026-09-15", "2026-10-20", 1652892022328480085, 725396560, "066745efe03832222ac5e5f742f69216a1a56d41", 3840, 2160, 60.0, 93.3),
    MenuVideo {
        first_seen: "2026-12-01",
        last_seen: None,
        manifest: 2795460546598869509,
        size: 812881948,
        sha1: "f8320d4dea3cc97b9e1813e0d2244e4ec0c26119",
        width: 3840,
        height: 2160,
        fps: 60.0,
        seconds: 104.5,
        note: Some("current"),
    },
];

pub fn by_manifest(manifest: u64) -> Option<&'static MenuVideo> {
    MENU_VIDEOS.iter().find(|video| video.manifest == manifest)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn table_has_25_distinct_videos_in_date_order() {
        assert_eq!(MENU_VIDEOS.len(), 25);
        assert_eq!(MENU_VIDEOS.iter().map(|v| v.manifest).collect::<BTreeSet<_>>().len(), 25);
        assert_eq!(MENU_VIDEOS.iter().map(|v| v.sha1).collect::<BTreeSet<_>>().len(), 25);
        assert!(MENU_VIDEOS.windows(2).all(|pair| pair[0].first_seen < pair[1].first_seen));
        for video in MENU_VIDEOS {
            assert!(video.sha1.len() == 40 && video.sha1.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
            assert!(video.last_seen.is_none_or(|last| last >= video.first_seen) && video.size > 0);
        }
        assert_eq!(MENU_VIDEOS.iter().filter(|v| v.last_seen.is_none()).count(), 1, "only the newest is current");
        assert_eq!(by_manifest(4920367627857187076).and_then(|v| v.note), Some("Steam launch"));
        assert_eq!(by_manifest(1), None);
        assert_eq!(by_manifest(RECOMMENDED).map(|v| v.first_seen), Some("2021-09-08"));
        assert_eq!(by_manifest(RECOMMENDED).unwrap().summary(), "1080p · 29.97 fps · 1:37 · 145 MB");
        assert_eq!(MENU_VIDEOS[24].summary(), "2160p · 60 fps · 1:45 · 775 MB");
        assert!(MENU_VIDEOS.iter().all(|v| v.fps > 20.0 && v.seconds > 20.0 && v.width * 9 == v.height * 16));
    }
}
