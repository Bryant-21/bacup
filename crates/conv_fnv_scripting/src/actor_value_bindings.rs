pub fn native_actor_value_binding(name: &str) -> Option<(&'static str, &'static str)> {
    match name.to_ascii_lowercase().as_str() {
        "aggression" => Some(("Aggression", "0002BC:Fallout4.esm")),
        "confidence" => Some(("Confidence", "0002BD:Fallout4.esm")),
        "assistance" => Some(("Assistance", "0002C1:Fallout4.esm")),
        "strength" => Some(("Strength", "0002C2:Fallout4.esm")),
        "perception" => Some(("Perception", "0002C3:Fallout4.esm")),
        "endurance" => Some(("Endurance", "0002C4:Fallout4.esm")),
        "charisma" => Some(("Charisma", "0002C5:Fallout4.esm")),
        "intelligence" => Some(("Intelligence", "0002C6:Fallout4.esm")),
        "agility" => Some(("Agility", "0002C7:Fallout4.esm")),
        "luck" => Some(("Luck", "0002C8:Fallout4.esm")),
        "health" => Some(("Health", "0002D4:Fallout4.esm")),
        "actionpoints" => Some(("ActionPoints", "0002D5:Fallout4.esm")),
        "speedmult" => Some(("SpeedMult", "0002DA:Fallout4.esm")),
        "damageresist" => Some(("DamageResist", "0002E3:Fallout4.esm")),
        "energyresist" => Some(("EnergyResist", "0002EB:Fallout4.esm")),
        "variable01" => Some(("Variable01", "000301:Fallout4.esm")),
        "variable02" => Some(("Variable02", "000302:Fallout4.esm")),
        "variable03" => Some(("Variable03", "000303:Fallout4.esm")),
        "variable04" => Some(("Variable04", "000304:Fallout4.esm")),
        "variable05" => Some(("Variable05", "000305:Fallout4.esm")),
        "variable06" => Some(("Variable06", "000306:Fallout4.esm")),
        "variable07" => Some(("Variable07", "000307:Fallout4.esm")),
        "variable08" => Some(("Variable08", "000308:Fallout4.esm")),
        "variable09" => Some(("Variable09", "000309:Fallout4.esm")),
        "variable10" => Some(("Variable10", "00030A:Fallout4.esm")),
        "perceptioncondition" => Some(("PerceptionCondition", "00036C:Fallout4.esm")),
        "endurancecondition" => Some(("EnduranceCondition", "00036D:Fallout4.esm")),
        "leftattackcondition" => Some(("LeftAttackCondition", "00036E:Fallout4.esm")),
        "rightattackcondition" => Some(("RightAttackCondition", "00036F:Fallout4.esm")),
        "leftmobilitycondition" => Some(("LeftMobilityCondition", "000370:Fallout4.esm")),
        "rightmobilitycondition" => Some(("RightMobilityCondition", "000371:Fallout4.esm")),
        "braincondition" => Some(("BrainCondition", "000372:Fallout4.esm")),
        "sneak" => Some(("Sneak", "00037F:Fallout4.esm")),
        "radiationrads" => Some(("Rads", "0002E1:Fallout4.esm")),
        "radresist" => Some(("RadResistExposure", "0002EA:Fallout4.esm")),
        "carryweight" => Some(("CarryWeight", "0002DC:Fallout4.esm")),
        "unarmeddamage" => Some(("UnarmedDamage", "0002DF:Fallout4.esm")),
        "energy" => Some(("Energy", "0002BE:Fallout4.esm")),
        "xp" => Some(("Experience", "0002C9:Fallout4.esm")),
        "meleedamage" => Some(("MeleeDamage", "0002DE:Fallout4.esm")),
        "bloodymess" => Some(("BloodyMess", "0002ED:Fallout4.esm")),
        "nighteye" => Some(("NightEye", "0002F4:Fallout4.esm")),
        "detectliferange" => Some(("DetectLifeRange", "0002F5:Fallout4.esm")),
        "critchance" => Some(("CritChance", "0002DD:Fallout4.esm")),
        "healrate" => Some(("HealRate", "0002D7:Fallout4.esm")),
        "paralysis" => Some(("Paralysis", "0002F2:Fallout4.esm")),
        // FO4 Survival's AVIFs (Fallout4.esm records), as the MGEF translator maps the FNV hardcore needs.
        "sleepdeprevation" => Some(("HC_SleepEffect", "000828:Fallout4.esm")),
        "hunger" => Some(("HC_HungerEffect", "000855:Fallout4.esm")),
        "dehydration" => Some(("HC_ThirstEffect", "000868:Fallout4.esm")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::native_actor_value_binding;

    #[test]
    fn legacy_creature_av_bindings_use_registered_native_identities() {
        let registrations = [
            ("Aggression", 0),
            ("Health", 24),
            ("Variable01", 69),
            ("PerceptionCondition", 176),
            ("EnduranceCondition", 177),
            ("LeftAttackCondition", 178),
            ("RightAttackCondition", 179),
            ("LeftMobilityCondition", 180),
            ("RightMobilityCondition", 181),
            ("BrainCondition", 182),
            ("Sneak", 195),
        ];
        for (name, legacy_index) in registrations {
            let expected = format!("{:06X}:Fallout4.esm", legacy_index + 700);
            assert_eq!(
                native_actor_value_binding(name),
                Some((name, expected.as_str()))
            );
            assert_eq!(
                native_actor_value_binding(&name.to_ascii_lowercase()),
                Some((name, expected.as_str()))
            );
        }
        for unsupported in [
            "Repair",
            "Science",
            "CraftingAbilityScience",
            "PowerArmorHeadCondition",
        ] {
            assert_eq!(native_actor_value_binding(unsupported), None);
        }
    }
}
