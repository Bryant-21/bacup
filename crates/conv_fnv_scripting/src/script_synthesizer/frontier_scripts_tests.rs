//! Compile failures of The Frontier's converted scripts, each reproduced from the script that showed it and compiled
//! against the FO4 headers and the Fusion natives.

use super::tests::{compiles_on_fo4, fnv_object_script};
use super::*;
use serde_json::json;

fn object_psc(eid: &str, source: &str, forms: &[(&str, &str, &str)]) -> String {
    translate_scpt_record(&fnv_object_script(eid, source, forms, &[]), "B21", "800800:FalloutNV.esm").unwrap().psc_text
}

fn effect_psc(eid: &str, source: &str, forms: &[(&str, &str, &str)]) -> String {
    let mut record = fnv_object_script(eid, source, forms, &[]);
    record["fields"].as_array_mut().unwrap().insert(0, json!({"SCHR": {"type": 256}}));
    translate_scpt_record(&record, "B21", "800800:FalloutNV.esm").unwrap().psc_text
}

struct Case {
    eid: &'static str,
    source: &'static str,
    forms: &'static [(&'static str, &'static str, &'static str)],
    effect: bool,
    expected: &'static [&'static str],
    clean: bool,
    compiles: bool,
}

#[test]
fn frontier_script_shapes_convert_and_compile() {
    let cases = [
        Case {
            eid: "PosProbe",
            source: "scn PosProbe\nref linkedREF\nref xpos\nref ypos\nbegin gamemode\n\tif linkedREF == 0\n\t\tset linkedREF to getlinkedREF\n\tendif\n\tif getpos x != linkedREF.getpos x\n\t\tset xpos to linkedREF.getpos x\n\t\tsetpos x xpos\n\t\tset ypos to getpos y - 20 * 2\n\t\tsetpos y ypos\n\tendif\nend\n",
            forms: &[],
            effect: false,
            expected: &["Float Property xpos Auto", "Float Property ypos Auto"],
            clean: true,
            compiles: true,
        },
        Case {
            eid: "KnockProbe",
            source: "scn KnockProbe\nref myself\nref mytarget\nBegin ScriptEffectStart\n\tset myself to this\n\tset mytarget to GetCombatTarget\n\tmyself.pushactoraway mytarget 10\n\tmyself.placeatme Caps001\nEnd\n",
            forms: &[("00000F", "Caps001", "MISC")],
            effect: true,
            expected: &["ObjectReference Property myself Auto", "myself = GetTargetActor()"],
            clean: false,
            compiles: true,
        },
        Case {
            eid: "CarProbe",
            source: "scn CarProbe\nref SpawnCar\nref ModCar\nref SpawnedCar\nref rCurrentCar\nref marker\nbegin gamemode\n\tif SpawnCar > 0\n\t\tset SpawnedCar to marker.placeatme SpawnCar\n\t\tset SpawnCar to 0\n\tendif\n\tif ModCar > 0\n\t\tset SpawnedCar to rCurrentCar.placeatme ModCar\n\t\tset ModCar to 0\n\tendif\nend\n",
            forms: &[],
            effect: false,
            expected: &["Form Property SpawnCar Auto", "Form Property ModCar Auto", "ObjectReference Property SpawnedCar Auto", "SpawnCar = None"],
            clean: false,
            compiles: true,
        },
        Case {
            eid: "JacketProbe",
            source: "scn JacketProbe\nref MyOwner\nref CurrentArmor\nref LastArmor\nbegin GameMode\n\tset MyOwner to GetContainer\n\tset CurrentArmor to MyOwner.GetEquippedObject 2\n\tif ( CurrentArmor != LastArmor )\n\t\tset LastArmor to CurrentArmor\n\tendif\nend\n",
            forms: &[],
            effect: false,
            expected: &["Form Property CurrentArmor Auto", "Form Property LastArmor Auto"],
            clean: false,
            compiles: true,
        },
        Case {
            eid: "PixProbe",
            source: "scn PixProbe\nint x\nref rForm\nref container\nref marker\nref object\nbegin onactivate\n\tlet x := container.GetNumItems\n\twhile x > 0\n\t\tlet x -= 1\n\t\tlet rForm := container.GetInventoryObject x\n\t\tset object to marker.PlaceAtMeHealthPercent rForm 1\n\t\tset x to container.getitemcount rForm\n\tloop\nend\n",
            forms: &[],
            effect: false,
            expected: &["Form Property rForm Auto"],
            clean: false,
            compiles: true,
        },
        Case {
            eid: "ClearProbe",
            source: "scn ClearProbe\nref rWeather\nbegin gamemode\n\tset rWeather to GetCurrentWeather\n\tif rWeather\n\t\tset rWeather to 0\n\tendif\nend\n",
            forms: &[],
            effect: false,
            expected: &["rWeather = None"],
            clean: false,
            compiles: true,
        },
        Case {
            eid: "CastProbe",
            source: "scn CastProbe\nref rLast\nbegin gamemode\n\tset rLast to Player.AuxVarGetRef \"*_Last\"\n\tif rLast\n\t\trLast.update3D\n\tendif\nend\n",
            forms: &[],
            effect: false,
            expected: &["(rLast as ObjectReference)"],
            clean: false,
            compiles: true,
        },
        Case {
            eid: "WeatherUdfProbe",
            source: "scn WeatherUdfProbe\nref rCurrentWeather\nfloat fWind\nbegin function {rCurrentWeather}\n\tset fWind to GetWeatherTraitNumeric rCurrentWeather 4\nend\n",
            forms: &[],
            effect: false,
            expected: &["Function Call(Form rCurrentWeather = None)"],
            clean: false,
            compiles: true,
        },
        Case {
            eid: "TankUdfProbe",
            source: "scn TankUdfProbe\nref rScript\nint iDamage\nbegin function {rScript}\n\tif rScript == WeatherUdfProbe\n\t\tset iDamage to 800\n\tendif\nend\n",
            forms: &[("800801", "WeatherUdfProbe", "SCPT")],
            effect: false,
            expected: &["Function Call(String rScript = \"\")"],
            clean: false,
            compiles: false,
        },
        Case {
            eid: "MsgUdfProbe",
            source: "scn MsgUdfProbe\nref rKilled\nbegin function {rKilled}\n\tShowMessage TFKillMsg\nend\n",
            forms: &[("800810", "TFKillMsg", "MESG")],
            effect: false,
            expected: &["Int B21ButtonPressed = -1"],
            clean: false,
            compiles: true,
        },
        Case {
            eid: "PathProbe",
            source: "scn PathProbe\nbegin onload\n\tSetSoundSourceFile Caps001 \"fx\\thefrontier\\ui\\\"\nend\n",
            forms: &[("00000F", "Caps001", "SOUN")],
            effect: false,
            expected: &["\"fx\\\\thefrontier\\\\ui\\\\\""],
            clean: false,
            compiles: true,
        },
        Case {
            eid: "HealthProbe",
            source: "scn HealthProbe\nfloat Health\nfloat Damage\nbegin gamemode\n\tset Health to GetAV Health\n\tset Damage to Health - 5\n\tDamageAV Health Damage\n\tif GetHealthPercentage <= 0.33\n\t\tset Damage to 0\n\tendif\nend\n",
            forms: &[],
            effect: false,
            expected: &["ActorValue Property HealthAV Auto Const", "Float Property Health Auto", "Self.GetValuePercentage(HealthAV)"],
            clean: false,
            compiles: true,
        },
        Case {
            eid: "NegProbe",
            source: "scn NegProbe\nfloat ypos\nfloat slow\nfloat zang\nbegin gamemode\n\tset ypos to player.getpos y -750\n\tset zang to getangle z -90\n\tset slow to slow -1.5 * 2\nend\n",
            forms: &[],
            effect: false,
            expected: &["GetPositionY() + -750", "slow + (-1.5 * 2)"],
            clean: true,
            compiles: true,
        },
        Case {
            eid: "RayProbe",
            source: "scn RayProbe\nref hitX\nref hitY\nref hitZ\nfloat d\nbegin gamemode\n\tif Player.GetRayCastPos hitX hitY hitZ 0 38 \"probe\"\n\t\tset d to hitX + hitY\n\tendif\nend\n",
            forms: &[],
            effect: false,
            expected: &["Float Property hitX Auto"],
            clean: true,
            compiles: true,
        },
        Case {
            eid: "ExtraProbe",
            source: "scn ExtraProbe\nshort n\nbegin gamemode\n\tif GetObjectiveDisplayed ExtraQuest 1 1\n\t\tset n to 1\n\tendif\n\tif GetGlobalValue ExtraGlobal 1\n\t\tset n to 2\n\tendif\nend\n",
            forms: &[("800820", "ExtraQuest", "QUST"), ("800821", "ExtraGlobal", "GLOB")],
            effect: false,
            expected: &[],
            clean: true,
            compiles: true,
        },
        Case {
            eid: "FwProbe",
            source: "scn FwProbe\nbegin gamemode\n\tfw FwWeather\nend\n",
            forms: &[("800822", "FwWeather", "WTHR")],
            effect: false,
            expected: &["ForceActive()"],
            clean: true,
            compiles: true,
        },
        Case {
            eid: "GrassProbe",
            source: "scn GrassProbe\nbegin gamemode\n\tSetGrassTraitNumeric ProbeGrass 8 25\nend\n",
            forms: &[("800823", "ProbeGrass", "GRAS")],
            effect: false,
            expected: &["Form Property ProbeGrass Auto Const", "Fusion:JIP.SetGrassTraitNumeric(ProbeGrass, 8, 25)"],
            clean: false,
            compiles: true,
        },
    ];
    for Case { eid, source, forms, effect, expected, clean, compiles } in cases {
        let psc = if effect { effect_psc(eid, source, forms) } else { object_psc(eid, source, forms) };
        for text in expected {
            assert!(psc.contains(text), "{eid}: {text} missing from:\n{psc}");
        }
        assert!(!clean || !psc.contains("unconverted"), "{eid}:\n{psc}");
        if compiles {
            compiles_on_fo4(&psc, &[]);
        }
    }
}
