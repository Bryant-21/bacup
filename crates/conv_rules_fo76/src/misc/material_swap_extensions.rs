//! FO76 accepts extensionless material paths in MSWP `BNAM`/`SNAM` (`BackPacks\Backpack_01\Backpack_01_*`).
//! FO4's own swaps always spell the `.bgsm`, wildcards included, so an extensionless path gets `.bgsm`.

use conv_core::error::ConversionError;
use conv_core::world::World;

use crate::family::{Ctx, Tally};

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    for id in world.target_form_ids(b"MSWP") {
        let Some(mut rec) = world.target_record(id) else { continue };
        let mut changed = false;
        for sub in rec.subs.iter_mut().filter(|s| matches!(&s.sig, b"BNAM" | b"SNAM")) {
            if let Some(path) = with_bgsm_extension(&sub.data) {
                sub.data = path;
                changed = true;
            }
        }
        if changed {
            tally.changed += 1;
            tally.upserts.push(rec);
        }
    }
    Ok(tally)
}

fn with_bgsm_extension(data: &[u8]) -> Option<Vec<u8>> {
    let path = &data[..data.iter().position(|&b| b == 0).unwrap_or(data.len())];
    let name = path.rsplit(|&b| b == b'\\' || b == b'/').next()?;
    if name.is_empty() || name.contains(&b'.') {
        return None;
    }
    Some([path, b".bgsm\0"].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensionless_swap_paths_get_bgsm() {
        assert_eq!(with_bgsm_extension(b"BackPacks\\Backpack_01\\Backpack_01_*\0").as_deref(), Some(b"BackPacks\\Backpack_01\\Backpack_01_*.bgsm\0".as_slice()));
        assert_eq!(with_bgsm_extension(b"BackPacks\\Backpack_01\\Backpack_01_Military\0").as_deref(), Some(b"BackPacks\\Backpack_01\\Backpack_01_Military.bgsm\0".as_slice()));
        assert_eq!(with_bgsm_extension(b"landscape\\ground\\craterdebris01*.bgsm\0"), None);
        assert_eq!(with_bgsm_extension(b"\0"), None);
    }
}
