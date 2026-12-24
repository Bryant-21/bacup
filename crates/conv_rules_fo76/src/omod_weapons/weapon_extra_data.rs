//! Projectile overrides FO76 sets outside the weapon record: the weapon's `FNAM` `override_projectile`
//! (offset 29) is pointed at the converted projectile. The Meltdown's beam (`ProjectileLaserMeltdownBeam`) is
//! referenced by no FO76 record; `weapon_extra_fks.yaml` pulls it and its effect meshes into the conversion.

use conv_core::error::ConversionError;
use conv_core::world::{FormKey, World};

use super::{Ctx, Tally, editor_id, encode_target, records_of_sig};

const PROJECTILE_OVERRIDES: &[(&str, u32, &str)] = &[("meltdown", 0x7A_316D, "SeventySix.esm")];
const FNAM_OVERRIDE_PROJECTILE_OFFSET: usize = 29;
const FNAM_MIN_LEN: usize = 33;

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    for mut record in records_of_sig(world, b"WEAP") {
        let Some(eid) = editor_id(&record) else { continue };
        let Some(&(_, local, plugin)) = PROJECTILE_OVERRIDES.iter().find(|(weapon, _, _)| *weapon == eid) else {
            continue;
        };
        let source = FormKey { plugin: world.intern(plugin), local };
        let Some(projectile) = world.map_source(source).and_then(|target| encode_target(world, target)) else {
            report.warnings.push(format!(
                "inject_weap_extra_data: cannot remap FK {local:06X}:{plugin} for ProjectileOverride"
            ));
            continue;
        };
        let Some(fnam) = record.first_mut(b"FNAM") else { continue };
        if fnam.len() < FNAM_MIN_LEN {
            continue;
        }
        fnam[FNAM_OVERRIDE_PROJECTILE_OFFSET..FNAM_OVERRIDE_PROJECTILE_OFFSET + 4].copy_from_slice(&projectile.to_le_bytes());
        report.changed += 1;
        report.deletes.push(record.form_id);
        report.upserts.push(record);
    }
    Ok(report)
}
