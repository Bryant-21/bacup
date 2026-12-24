#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameFileKind {
    Texture,
    Material,
}

/// Textures keep their `Textures/` segment, materials drop `Materials/`; either falls back to after `Data/`,
/// then to the file name. Forward slashes.
pub fn to_game_relative_path(abs_path: &str, kind: GameFileKind) -> String {
    let path = abs_path.replace('\\', "/");
    let parts: Vec<&str> = path.split('/').collect();
    let find = |name: &str| parts.iter().position(|p| p.eq_ignore_ascii_case(name));
    let from = match kind {
        GameFileKind::Texture => find("textures"),
        GameFileKind::Material => find("materials").map(|i| i + 1),
    }
    .or_else(|| find("data").map(|i| i + 1));
    match from {
        Some(i) => parts[i..].join("/"),
        None => parts.last().copied().unwrap_or(abs_path).to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::GameFileKind::{Material, Texture};
    use super::to_game_relative_path as rel;

    #[test]
    fn textures() {
        assert_eq!(rel("X:/FO4/Data/Textures/Weapons/10mm/receiver_d.dds", Texture), "Textures/Weapons/10mm/receiver_d.dds");
        assert_eq!(rel("X:/MyMod/Textures/Weapons/10mm/receiver_d.dds", Texture), "Textures/Weapons/10mm/receiver_d.dds");
        assert_eq!(rel(r"X:\FO4\Data\Textures\Weapons\10mm\d.dds", Texture), "Textures/Weapons/10mm/d.dds");
        assert_eq!(rel("X:/FO4/Data/textures/Weapons/d.dds", Texture), "textures/Weapons/d.dds");
        assert_eq!(rel("X:/FO4/Data/SomeOtherFolder/d.dds", Texture), "SomeOtherFolder/d.dds");
        assert_eq!(rel("X:/random/d.dds", Texture), "d.dds");
    }

    #[test]
    fn materials() {
        assert_eq!(rel("X:/FO4/Data/Materials/template/WeaponMetalTemplate_Wet.bgsm", Material), "template/WeaponMetalTemplate_Wet.bgsm");
        assert_eq!(rel("X:/MyMod/Materials/template/WeaponMetalTemplate_Wet.bgsm", Material), "template/WeaponMetalTemplate_Wet.bgsm");
        assert_eq!(rel(r"X:\FO4\Data\Materials\template\Wet.bgsm", Material), "template/Wet.bgsm");
        assert_eq!(rel("X:/FO4/Data/template/Wet.bgsm", Material), "template/Wet.bgsm");
        assert_eq!(rel("X:/random/Wet.bgsm", Material), "Wet.bgsm");
        assert_eq!(rel("X:/FO4/Data/materials/template/Wet.bgsm", Material), "template/Wet.bgsm");
    }
}
