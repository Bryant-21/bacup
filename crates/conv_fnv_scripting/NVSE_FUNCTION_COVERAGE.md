# xNVSE function coverage (FNV -> FO4 Papyrus over Fusion:NVSE)

Every core xNVSE 6.4.9 command, how the FNV/FO3 script converter lowers it, and the plugin commands it stubs.
Companion of `GECK_FUNCTION_COVERAGE.md`.

- **Library**: `mods/fusion-papyrus-fo4` `Scripts/Source/User/Fusion/NVSE.psc` (fixture copy:
  `crates/conversion/src/test_fixtures/legends_natives/Fusion/NVSE.psc`); command table and kinds from its
  `docs/NVSE_FUNCTIONS.md` / `docs/nvse_functions.tsv`.
- **Map**: `src/data/nvse_script_functions.yaml`, generated from NVSE.psc + nvse_functions.tsv: one entry per declared
  function plus `Name/N` entries for omitted optional arguments; reference commands pass `{self}`; format-string
  commands (`PrintToConsole "%g" x`) wrap their text in `sv_Construct`; in-place string commands (`sv_Erase s 0 3`)
  assign back (`s = Fusion:NVSE.sv_Erase(s, 0, 3)`).
- **Stub**: `src/data/extender_commands.tsv` lists every xNVSE, JIP LN, JohnnyGuitar, SUP and AnhNVSE command. A call to one
  with no map entry (or an arity the library does not take) turns only its own statement into
  `; B21 unconverted: script translation stub: <plugin> command '<name>' ...` (counted as a loss), even in strict
  object scripts. Everything else in the script still converts.
- **Status**: `mapped` (Fusion:NVSE call), `syntax` (lowered by the parser/lowering, no runtime function),
  `dropped` (statement becomes a comment), `stub` (per-statement stub, reason given).
- Tests: `function_map::tests::nvse_syntax_lowers_and_compiles`, `unprovided_extender_calls_become_per_statement_stubs`,
  `nvse_user_defined_functions_lower_and_compile`, `nvse_map_entries_name_declared_library_functions`,
  `extender_map_entries_lower_and_compile` (every entry of every plugin, every arity).
- Regenerate: `uv run python tools/gen_nvse_map.py <library root> src/data/nvse_script_functions.yaml <unmapped.tsv>`, then
  `uv run python tools/gen_coverage.py <library root>/docs/NVSE_FUNCTIONS.md src/data/nvse_script_functions.yaml <unmapped.tsv> src/data/extender_commands.tsv NVSE_FUNCTION_COVERAGE.md`.

## Summary

Core xNVSE commands: 634. mapped 265, syntax 12, dropped 1, stub 356.

Fusion:NVSE functions declared in NVSE.psc and mapped (incl. the 15 Fusion extensions used by the syntax lowering): 266.

Plugin commands (JIP LN, JohnnyGuitar, SUP and AnhNVSE are post-1.0 plugins): `Fusion:JIP` / `Fusion:JohnnyGuitar` / `Fusion:SUP` / `Fusion:Anh`
natives and the commands with a Fallout 4 / F4SE / Fusion equivalent are mapped like xNVSE; the rest is stubbed per statement: JIP LN 1118 commands, mapped 294, stub 824; JohnnyGuitar 411 commands, mapped 57, stub 354; SUP 168 commands, mapped 27, stub 141; AnhNVSE 46 commands, mapped 43, dropped 3 (no Fallout 4 effect: weapon jam time and NPC fire delay min / max), stub 0.

hNVSE 1.20 (`fnv_to_fo4_script_functions.yaml`, `Fusion:hNVSE`): both commands mapped. `SetWorldspaceMapBounds` with constant
arguments in a `gr_`/`ln_` runner file is baked into the converted WRLD's MNAM at conversion time (`run/fnv_runner.rs`; the
statement leaves the runner), otherwise it calls `Fusion:hNVSE.SetWorldspaceMapBounds`; `GetCellRegions` calls
`Fusion:hNVSE.GetCellRegions`. `GetPluginVersion "hNVSE"` reports 120. `bMergeRegionLists` (an INI-gated patch of the engine's
CELL loader, not a command) is unported: Nova Arizona does not enable it.

NVSE syntax supported: `array_var`, `string_var`, `let` / `:=` / compound assignment, `a[k]` / `a->k` reads and
writes, `ar_Erase a[lo:hi]` slices, `[...]` array and `{k::v}` map literals, `k::v` pair arguments, `$x` / `ToString`,
`^`, `eval` / `if eval`, `while`/`loop`, `foreach x <- arr|string`, `break` / `continue`, `Begin Function {args}`,
`SetFunctionValue`, `call`, inline `int x := expr`.

Not supported (statement becomes a stub/`B21 unconverted` comment in lenient scripts, fails a strict one):
`foreach` over a container reference, slices outside `ar_Erase`, inline lambdas (`Begin Function` inside an
expression), UDF-taking commands (`ar_Filter`, `ForEachInList`, `CallAfterSeconds`, event handlers), `Label`/`Goto`.

## Core xNVSE commands

| Command | Library kind | Status | Target / reason |
|---|---|---|---|
| ar_Construct | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Construct({arg0})` |
| ar_Size | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Size({arg0})` |
| ar_Dump | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Dump({arg0})` |
| ar_DumpID | FusionPapyrus native | mapped | `Fusion:NVSE.ar_DumpID({arg0})` |
| ar_Erase | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Erase({arg0}, {arg1}, {arg2})` |
| ar_Sort | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Sort({arg0}, {arg1})` |
| ar_CustomSort | converter construct | stub | converter lowering: Takes a UDF: the converter inlines a loop over ar_Keys/ar_Get*At (or FormList.GetAt) that calls the converted function. |
| ar_SortAlpha | FusionPapyrus native | mapped | `Fusion:NVSE.ar_SortAlpha({arg0}, {arg1})` |
| ar_Find | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Find({arg0}, {arg1}, {arg2}, {arg3})` |
| ar_First | FusionPapyrus native | mapped | `Fusion:NVSE.ar_First({arg0})` |
| ar_Last | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Last({arg0})` |
| ar_Next | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Next({arg0}, {arg1})` |
| ar_Prev | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Prev({arg0}, {arg1})` |
| ar_Keys | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Keys({arg0})` |
| ar_HasKey | FusionPapyrus native | mapped | `Fusion:NVSE.ar_HasKey({arg0}, {arg1})` |
| ar_BadStringIndex | Papyrus emulation | mapped | `Fusion:NVSE.ar_BadStringIndex()` |
| ar_BadNumericIndex | Papyrus emulation | mapped | `Fusion:NVSE.ar_BadNumericIndex()` |
| ar_Copy | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Copy({arg0})` |
| ar_DeepCopy | FusionPapyrus native | mapped | `Fusion:NVSE.ar_DeepCopy({arg0})` |
| ar_Null | Papyrus emulation | mapped | `Fusion:NVSE.ar_Null()` |
| ar_Resize | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Resize({arg0}, {arg1}, {arg2})` |
| ar_Insert | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Insert({arg0}, {arg1}, {arg2})` |
| ar_InsertRange | FusionPapyrus native | mapped | `Fusion:NVSE.ar_InsertRange({arg0}, {arg1}, {arg2})` |
| ar_Append | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Append({arg0}, {arg1})` |
| ar_List | FusionPapyrus native | mapped | `Fusion:NVSE.ar_List({arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5}, {arg6}, {arg7}, {arg8}, {arg9}, {arg10}, {arg11}, {arg12}, {arg13}, {arg14}, {arg15}, {arg16}, {arg17}, {arg18}, {arg19})` |
| ar_Map | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Map({arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5}, {arg6}, {arg7}, {arg8}, {arg9}, {arg10}, {arg11}, {arg12}, {arg13}, {arg14}, {arg15}, {arg16}, {arg17}, {arg18}, {arg19})` |
| ar_Range | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Range({arg0}, {arg1}, {arg2})` |
| ar_Packed | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Packed({arg0})` |
| ar_DumpF | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Writes arbitrary files from a script: not provided (unsafe). Use PrintToConsole / Debug.TraceUser. |
| ar_FindWhere | converter construct | stub | converter lowering: Takes a UDF: the converter inlines a loop over ar_Keys/ar_Get*At (or FormList.GetAt) that calls the converted function. |
| ar_Filter | converter construct | stub | converter lowering: Takes a UDF: the converter inlines a loop over ar_Keys/ar_Get*At (or FormList.GetAt) that calls the converted function. |
| ar_MapTo | converter construct | stub | converter lowering: Takes a UDF: the converter inlines a loop over ar_Keys/ar_Get*At (or FormList.GetAt) that calls the converted function. |
| ar_Generate | converter construct | stub | converter lowering: Takes a UDF: the converter inlines a loop over ar_Keys/ar_Get*At (or FormList.GetAt) that calls the converted function. |
| ar_Init | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Init({arg0}, {arg1})` |
| ar_DeepEquals | FusionPapyrus native | mapped | `Fusion:NVSE.ar_DeepEquals({arg0}, {arg1})` |
| ar_ForEach | converter construct | stub | converter lowering: Takes a UDF: the converter inlines a loop over ar_Keys/ar_Get*At (or FormList.GetAt) that calls the converted function. |
| ar_Any | converter construct | stub | converter lowering: Takes a UDF: the converter inlines a loop over ar_Keys/ar_Get*At (or FormList.GetAt) that calls the converted function. |
| ar_All | converter construct | stub | converter lowering: Takes a UDF: the converter inlines a loop over ar_Keys/ar_Get*At (or FormList.GetAt) that calls the converted function. |
| ar_Unique | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Unique({arg0})` |
| ar_Exists | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Exists({arg0}, {arg1})` |
| ar_Count | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Count({arg0}, {arg1})` |
| ar_CountWhere | converter construct | stub | converter lowering: Takes a UDF: the converter inlines a loop over ar_Keys/ar_Get*At (or FormList.GetAt) that calls the converted function. |
| ar_GetNth | FusionPapyrus native | mapped | `Fusion:NVSE.ar_GetNth({arg0}, {arg1})` |
| ar_Cat | FusionPapyrus native | mapped | `Fusion:NVSE.ar_Cat({arg0}, {arg1}, {arg2})` |
| GetNVSEVersion | Papyrus emulation | mapped | `Fusion:NVSE.GetNVSEVersion()` |
| GetNVSERevision | Papyrus emulation | mapped | `Fusion:NVSE.GetNVSERevision()` |
| GetNVSEBeta | Papyrus emulation | mapped | `Fusion:NVSE.GetNVSEBeta()` |
| DumpDocs | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE command-table documentation dump; no Papyrus meaning. |
| PrintToConsole | FusionPapyrus native | mapped | `Fusion:NVSE.PrintToConsole({arg0})` |
| DebugPrint | FusionPapyrus native | mapped | `Fusion:NVSE.DebugPrint({arg0})` |
| SetDebugMode | FusionPapyrus native | mapped | `Fusion:NVSE.SetDebugMode({arg0}, {arg1})` |
| GetDebugMode | FusionPapyrus native | mapped | `Fusion:NVSE.GetDebugMode({arg0})` |
| GetConsoleEcho | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE console-echo mode of the FNV console; Fallout 4 has no equivalent switch. |
| SetConsoleEcho | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE console-echo mode of the FNV console; Fallout 4 has no equivalent switch. |
| HasConsoleOutputFilename | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE's -file console capture; no Fallout 4 equivalent. |
| GetConsoleOutputFilename | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE's -file console capture; no Fallout 4 equivalent. |
| GetBaseNumFactions | FusionPapyrus native | mapped | `Fusion:NVSE.GetBaseNumFactions({arg0} as ActorBase)` |
| GetBaseNthFaction | FusionPapyrus native | mapped | `Fusion:NVSE.GetBaseNthFaction({arg0}, {arg1} as ActorBase)` |
| GetBaseNthRank | FusionPapyrus native | mapped | `Fusion:NVSE.GetBaseNthRank({arg0}, {arg1} as ActorBase)` |
| GetNumRanks | pending | stub | library pending: TESFaction rank data is not defined in CommonLibF4 (incomplete type); needs the RANK array offsets. |
| GetNumericGameSetting | FusionPapyrus native | mapped | `Fusion:NVSE.GetNumericGameSetting({arg0})` |
| SetNumericGameSetting | FusionPapyrus native | mapped | `Fusion:NVSE.SetNumericGameSetting({arg0}, {arg1})` |
| GetNumericIniSetting | FusionPapyrus native | mapped | `Fusion:NVSE.GetNumericIniSetting({arg0})` |
| SetNumericIniSetting | FusionPapyrus native | mapped | `Fusion:NVSE.SetNumericIniSetting({arg0}, {arg1})` |
| GetCrosshairRef | FusionPapyrus native | mapped | `Fusion:NVSE.GetCrosshairRef()` |
| GetGameRestarted | FusionPapyrus native | mapped | `Fusion:NVSE.GetGameRestarted({arg0})` |
| GetGameLoaded | FusionPapyrus native | mapped | `Fusion:NVSE.GetGameLoaded({arg0})` |
| IsModLoaded | Fallout 4 / F4SE equivalent | mapped | `Game.IsPluginInstalled({arg0})` |
| GetModIndex | FusionPapyrus native | mapped | `Fusion:NVSE.GetModIndex({arg0})` |
| GetNumLoadedMods | FusionPapyrus native | mapped | `Fusion:NVSE.GetNumLoadedMods()` |
| GetSourceModIndex | FusionPapyrus native | mapped | `Fusion:NVSE.GetSourceModIndex({arg0})` |
| GetDebugSelection | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Game.GetCurrentConsoleRef()) |
| GetLocalRefIndex | FusionPapyrus native | mapped | `Fusion:NVSE.GetLocalRefIndex({arg0})` |
| BuildRef | FusionPapyrus native | mapped | `Fusion:NVSE.BuildRef({arg0}, {arg1})` |
| MessageEx | Papyrus emulation | mapped | `Fusion:NVSE.MessageEx({arg0})` |
| MessageBoxEx | Papyrus emulation | mapped | `Fusion:NVSE.MessageBoxEx({arg0})` |
| GetGridsToLoad | Papyrus emulation | mapped | `Fusion:NVSE.GetGridsToLoad()` |
| OutputLocalMapPicturesOverride | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV local-map export debug switches. |
| SetOutputLocalMapPicturesGrids | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV local-map export debug switches. |
| AddSpellNS | Fallout 4 / F4SE equivalent | mapped | `({self} as Actor).AddSpell({arg0} as Spell, false)` |
| DisablePlayerControlsAlt | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: InputEnableLayer.Create() then layer.DisablePlayerControls(...) held by the calling script) |
| EnablePlayerControlsAlt | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: layer.EnablePlayerControls(...) / layer.Delete()) |
| GetPlayerControlsDisabledAlt | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: InputEnableLayer.IsMovementEnabled / IsFightingEnabled / ... on the script's layer) |
| DisablePlayerControlsAltEx | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: InputEnableLayer.Create() then layer.DisablePlayerControls(...) held by the calling script) |
| EnablePlayerControlsAltEx | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: layer.EnablePlayerControls(...) / layer.Delete()) |
| GetPlayerControlsDisabledAltEx | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: InputEnableLayer.IsMovementEnabled / IsFightingEnabled / ... on the script's layer) |
| IsKeyPressed | FusionPapyrus native | mapped | `Fusion:NVSE.IsKeyPressed({arg0}, {arg1})` |
| TapKey | FusionPapyrus native | mapped | `Fusion:NVSE.TapKey({arg0})` |
| HoldKey | FusionPapyrus native | mapped | `Fusion:NVSE.HoldKey({arg0})` |
| ReleaseKey | FusionPapyrus native | mapped | `Fusion:NVSE.ReleaseKey({arg0})` |
| DisableKey | pending | stub | library pending: Needs an input-event filter hook (BSInputEventReceiver); Fallout 4 InputEnableLayer works per control category, not per key. |
| EnableKey | pending | stub | library pending: Needs an input-event filter hook (BSInputEventReceiver); Fallout 4 InputEnableLayer works per control category, not per key. |
| GetNumKeysPressed | FusionPapyrus native | mapped | `Fusion:NVSE.GetNumKeysPressed()` |
| GetKeyPress | FusionPapyrus native | mapped | `Fusion:NVSE.GetKeyPress({arg0})` |
| GetNumMouseButtonsPressed | FusionPapyrus native | mapped | `Fusion:NVSE.GetNumMouseButtonsPressed()` |
| GetMouseButtonPress | FusionPapyrus native | mapped | `Fusion:NVSE.GetMouseButtonPress({arg0})` |
| GetControl | FusionPapyrus native | mapped | `Fusion:NVSE.GetControl({arg0})` |
| GetAltControl | FusionPapyrus native | mapped | `Fusion:NVSE.GetAltControl({arg0})` |
| MenuTapKey | FusionPapyrus native | mapped | `Fusion:NVSE.MenuTapKey({arg0})` |
| MenuHoldKey | FusionPapyrus native | mapped | `Fusion:NVSE.MenuHoldKey({arg0})` |
| MenuReleaseKey | FusionPapyrus native | mapped | `Fusion:NVSE.MenuReleaseKey({arg0})` |
| DisableControl | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: InputEnableLayer.EnableXControls(False) for the control's category (movement, fighting, activate, VATS, ...)) |
| EnableControl | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: InputEnableLayer.EnableXControls(False) for the control's category (movement, fighting, activate, VATS, ...)) |
| TapControl | Papyrus emulation | mapped | `Fusion:NVSE.TapControl({arg0})` |
| SetControl | pending | stub | library pending: Remapping through ControlMap::RemapButton (ID in CommonLib, untested). |
| SetAltControl | pending | stub | library pending: Remapping through ControlMap::RemapButton (ID in CommonLib, untested). |
| SetIsControl | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE RegisterForControl(name) / OnControlDown deliver control events directly) |
| IsControl | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE RegisterForControl(name) / OnControlDown deliver control events directly) |
| IsKeyDisabled | pending | stub | library pending: Needs an input-event filter hook (BSInputEventReceiver); Fallout 4 InputEnableLayer works per control category, not per key. |
| IsControlDisabled | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: InputEnableLayer.EnableXControls(False) for the control's category (movement, fighting, activate, VATS, ...)) |
| IsControlPressed | Papyrus emulation | mapped | `Fusion:NVSE.IsControlPressed({arg0}, {arg1})` |
| GetDisabledKeys | pending | stub | library pending: Needs an input-event filter hook (BSInputEventReceiver); Fallout 4 InputEnableLayer works per control category, not per key. |
| GetPressedKeys | FusionPapyrus native | mapped | `Fusion:NVSE.GetPressedKeys()` |
| GetWeight | Fallout 4 / F4SE equivalent | mapped | `{self}.GetBaseObject().GetWeight()` |
| GetHealth | FusionPapyrus native | mapped | `Fusion:NVSE.GetHealth({arg0})` |
| GetValue | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Form.GetGoldValue()) |
| SetWeight | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Form.SetWeight(w)) |
| SetHealth | FusionPapyrus native | mapped | `Fusion:NVSE.SetHealth({arg0}, {arg1})` |
| SetBaseItemValue | Fallout 4 / F4SE equivalent | mapped | `{arg0}.SetGoldValue({arg1})` |
| GetType | FusionPapyrus native | mapped | `Fusion:NVSE.GetType({arg0})` |
| GetRepairList | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV item repair lists; Fallout 4 items have no condition. |
| GetEquipType | FusionPapyrus native | mapped | `Fusion:NVSE.GetEquipType({arg0})` |
| GetWeaponAmmo | Fallout 4 / F4SE equivalent | mapped | `InstanceData.GetAmmo(({arg0} as Weapon).GetInstanceOwner())` |
| GetWeaponClipRounds | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetAmmoCapacity/SetAmmoCapacity(owner)) |
| GetAttackDamage | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetAttackDamage/SetAttackDamage(owner)) |
| GetWeaponType | FusionPapyrus native | mapped | `Fusion:NVSE.GetWeaponType({arg0})` |
| GetWeaponMinSpread | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 spread lives in the weapon's AimModel form; no F4SE accessor. |
| GetWeaponSpread | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 spread lives in the weapon's AimModel form; no F4SE accessor. |
| GetWeaponProjectile | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetProjectileOverride/SetProjectileOverride(owner) (the base projectile is on the Ammo)) |
| GetWeaponSightFOV | FusionPapyrus native | mapped | `Fusion:NVSE.GetWeaponSightFOV({arg0})` |
| GetWeaponMinRange | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetMinRange/SetMinRange(owner)) |
| GetWeaponMaxRange | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetMaxRange/SetMaxRange(owner)) |
| GetWeaponAmmoUse | FusionPapyrus native | mapped | `Fusion:NVSE.GetWeaponAmmoUse({arg0})` |
| GetWeaponActionPoints | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetActionPointCost/SetActionPointCost(owner)) |
| GetWeaponCritDamage | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetCritMultiplier/SetCritMultiplier(owner) (Fallout 4 crits are a multiplier)) |
| GetWeaponCritChance | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetCritChargeBonus/SetCritChargeBonus(owner) (Fallout 4 crits charge a meter)) |
| GetWeaponCritEffect | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Critical spell of WEAP DNAM; not exposed by F4SE. |
| GetWeaponFireRate | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetSpeed/SetSpeed(owner) (attack speed multiplier)) |
| GetWeaponAnimAttackMult | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetSpeed/SetSpeed(owner)) |
| GetWeaponRumbleLeftMotor | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Controller rumble data; not exposed. |
| GetWeaponRumbleRightMotor | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Controller rumble data; not exposed. |
| GetWeaponRumbleDuration | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Controller rumble data; not exposed. |
| GetWeaponRumbleWavelength | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Controller rumble data; not exposed. |
| GetWeaponAnimShotsPerSec | FusionPapyrus native | mapped | `Fusion:NVSE.GetWeaponAnimShotsPerSec({arg0})` |
| GetWeaponAnimReloadTime | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetReloadSpeed/SetReloadSpeed(owner)) |
| GetWeaponAnimJamTime | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 weapons do not jam. |
| GetWeaponSkill | FusionPapyrus native | mapped | `Fusion:NVSE.GetWeaponSkill({arg0})` |
| GetWeaponResistType | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetResist/SetResist(owner) (an ActorValue)) |
| GetWeaponFireDelayMin | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV burst delay fields. |
| GetWeaponFireDelayMax | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV burst delay fields. |
| GetWeaponAnimMult | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetSpeed/SetSpeed(owner)) |
| GetWeaponReach | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetReach/SetReach(owner)) |
| GetWeaponIsAutomatic | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetFlag/SetFlag(owner, kFlag_Automatic)) |
| GetWeaponHandGrip | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV hand-grip animation enum; Fallout 4 uses animation subgraphs. |
| GetWeaponReloadAnim | FusionPapyrus native | mapped | `Fusion:NVSE.GetWeaponReloadAnim({arg0})` |
| GetWeaponBaseVATSChance | not applicable in Fallout 4 | stub | not applicable in Fallout 4: VATS to-hit bonus of WEAP DNAM; not exposed by F4SE. |
| GetWeaponAttackAnimation | FusionPapyrus native | mapped | `Fusion:NVSE.GetWeaponAttackAnimation({arg0})` |
| GetWeaponNumProjectiles | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetNumProjectiles/SetNumProjectiles(owner)) |
| GetWeaponAimArc | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV aim arc; Fallout 4 aim comes from the AimModel. |
| GetWeaponLimbDamageMult | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Limb damage multiplier of WEAP DNAM; not exposed by F4SE. |
| GetWeaponSightUsage | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV sight usage; Fallout 4 uses SightedTransition (F4SE InstanceData.GetSightedTransition). |
| GetWeaponHasScope | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Form.HasKeyword / WornHasKeyword(HasScope keyword) on the weapon instance) |
| GetEquippedObject | FusionPapyrus native | mapped | `Fusion:NVSE.GetEquippedObject({self} as Actor, {arg0})` |
| GetEquippedCurrentHealth | FusionPapyrus native | mapped | `Fusion:NVSE.GetEquippedCurrentHealth({self} as Actor, {arg0})` |
| CompareNames | FusionPapyrus native | mapped | `Fusion:NVSE.CompareNames({arg0}, {arg1})` |
| SetName | Fallout 4 / F4SE equivalent | mapped | `{arg1}.SetName({arg0})` |
| GetHotkeyItem | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE FavoritesManager.GetFavorites()/SetFavorites() (Fallout 4 has 12 favorites slots)) |
| GetNumItems | FusionPapyrus native | mapped | `Fusion:NVSE.GetNumItems({self})` |
| GetInventoryObject | FusionPapyrus native | mapped | `Fusion:NVSE.GetInventoryObject({self}, {arg0})` |
| SetEquippedCurrentHealth | FusionPapyrus native | mapped | `Fusion:NVSE.SetEquippedCurrentHealth({self} as Actor, {arg0}, {arg1})` |
| GetCurrentHealth | FusionPapyrus native | mapped | `Fusion:NVSE.GetCurrentHealth({self})` |
| SetCurrentHealth | FusionPapyrus native | mapped | `Fusion:NVSE.SetCurrentHealth({self}, {arg0})` |
| GetArmorAR | FusionPapyrus native | mapped | `Fusion:NVSE.GetArmorAR({arg0})` |
| IsPowerArmor | Fallout 4 / F4SE equivalent | mapped | `{self}.GetBaseObject().HasKeyword(Game.GetFormFromFile(0x0004D8A1, \` |
| SetIsPowerArmor | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 power armor is a furniture/frame system, not an armor flag. |
| SetRepairList | FusionPapyrus native | mapped | `Fusion:NVSE.SetRepairList({arg0} as FormList, {arg1})` |
| IsQuestItem | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 quest items are per-reference alias flags (Quest Object), not a base-form flag. |
| SetQuestItem | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 quest items are per-reference alias flags (Quest Object), not a base-form flag. |
| GetObjectEffect | FusionPapyrus native | mapped | `Fusion:NVSE.GetObjectEffect({arg0})` |
| SetWeaponAmmo | Fallout 4 / F4SE equivalent | mapped | `statement block` |
| SetWeaponClipRounds | Fallout 4 / F4SE equivalent | mapped | `InstanceData.SetAmmoCapacity(({arg1} as Weapon).GetInstanceOwner(), {arg0})` |
| SetAttackDamage | Fallout 4 / F4SE equivalent | mapped | `InstanceData.SetAttackDamage(({arg1} as Weapon).GetInstanceOwner(), {arg0})` |
| SetWeaponType | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV weapon animation type enum; Fallout 4 uses weapon keywords and animation subgraphs. |
| SetWeaponMinSpread | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 spread lives in the weapon's AimModel form; no F4SE accessor. |
| SetWeaponSpread | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 spread lives in the weapon's AimModel form; no F4SE accessor. |
| SetWeaponProjectile | Fallout 4 / F4SE equivalent | mapped | `InstanceData.SetProjectileOverride(({arg1} as Weapon).GetInstanceOwner(), {arg0} as Projectile)` |
| SetWeaponSightFOV | FusionPapyrus native | mapped | `Fusion:NVSE.SetWeaponSightFOV({arg0}, {arg1})` |
| SetWeaponMinRange | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetMinRange/SetMinRange(owner)) |
| SetWeaponMaxRange | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetMaxRange/SetMaxRange(owner)) |
| SetWeaponAmmoUse | FusionPapyrus native | mapped | `Fusion:NVSE.SetWeaponAmmoUse({arg0}, {arg1})` |
| SetWeaponActionPoints | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetActionPointCost/SetActionPointCost(owner)) |
| SetWeaponCritDamage | FusionPapyrus native | mapped | `Fusion:NVSE.SetWeaponCritDamage({arg0}, {arg1})` |
| SetWeaponCritChance | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetCritChargeBonus/SetCritChargeBonus(owner) (Fallout 4 crits charge a meter)) |
| SetWeaponCritEffect | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Critical spell of WEAP DNAM; not exposed by F4SE. |
| SetWeaponAnimAttackMult | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetSpeed/SetSpeed(owner)) |
| SetWeaponAnimMult | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetSpeed/SetSpeed(owner)) |
| SetWeaponReach | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetReach/SetReach(owner)) |
| SetWeaponIsAutomatic | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetFlag/SetFlag(owner, kFlag_Automatic)) |
| SetWeaponHandGrip | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV hand-grip animation enum; Fallout 4 uses animation subgraphs. |
| SetWeaponReloadAnim | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV reload animation enum; Fallout 4 uses animation subgraphs. |
| SetWeaponBaseVATSChance | not applicable in Fallout 4 | stub | not applicable in Fallout 4: VATS to-hit bonus of WEAP DNAM; not exposed by F4SE. |
| SetWeaponAttackAnimation | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV attack animation enum; Fallout 4 uses animation subgraphs. |
| SetWeaponNumProjectiles | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetNumProjectiles/SetNumProjectiles(owner)) |
| SetWeaponAimArc | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV aim arc; Fallout 4 aim comes from the AimModel. |
| SetWeaponLimbDamageMult | FusionPapyrus native | mapped | `Fusion:NVSE.SetWeaponLimbDamageMult({arg0}, {arg1})` |
| SetWeaponSightUsage | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV sight usage; Fallout 4 uses SightedTransition (F4SE InstanceData.GetSightedTransition). |
| GetWeaponItemMod | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE ObjectReference.GetAllMods() / Actor.GetWornItemMods(slot) and ObjectMod.GetPropertyModifiers() (Fallout 4 OMODs replace FNV's three weapon-mod slots)) |
| GetArmorDT | FusionPapyrus native | mapped | `Fusion:NVSE.GetArmorDT({arg0})` |
| SetArmorAR | FusionPapyrus native | mapped | `Fusion:NVSE.SetArmorAR({arg0}, {arg1})` |
| SetArmorDT | FusionPapyrus native | mapped | `Fusion:NVSE.SetArmorDT({arg0}, {arg1})` |
| GetWeaponRequiredStrength | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 weapons have no strength requirement. |
| GetWeaponRequiredSkill | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 weapons have no skill requirement. |
| SetWeaponRequiredStrength | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 weapons have no strength requirement. |
| SetWeaponRequiredSkill | FusionPapyrus native | mapped | `Fusion:NVSE.SetWeaponRequiredSkill({arg0}, {arg1})` |
| SetWeaponResistType | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetResist/SetResist(owner) (an ActorValue)) |
| SetWeaponSkill | FusionPapyrus native | mapped | `Fusion:NVSE.SetWeaponSkill({arg0}, {arg1})` |
| GetAmmoSpeed | pending | stub | library pending: Projectile speed of the ammo's projectile (BGSProjectile data). |
| GetAmmoConsumedPercent | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV ammo-recovery percentage; Fallout 4 has none. |
| GetAmmoCasing | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV ammo casing item (for crafting); Fallout 4 ammo has no casing form. |
| GetPlayerCurrentAmmoRounds | Papyrus emulation | mapped | `Fusion:NVSE.GetPlayerCurrentAmmoRounds()` |
| SetPlayerCurrentAmmoRounds | Papyrus emulation | mapped | `Fusion:NVSE.SetPlayerCurrentAmmoRounds({arg0})` |
| GetPlayerCurrentAmmo | Papyrus emulation | mapped | `Fusion:NVSE.GetPlayerCurrentAmmo()` |
| SetNameEx | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Form.SetName(sv_Construct(fmt, ...))) |
| TempCloneForm | pending | stub | library pending: Run-time form cloning needs IFormFactory + save handling. |
| IsClonedForm | pending | stub | library pending: Run-time form cloning needs IFormFactory + save handling. |
| SetWeaponFireRate | Fallout 4 / F4SE equivalent | mapped | `InstanceData.SetSpeed(({arg1} as Weapon).GetInstanceOwner(), {arg0})` |
| GetWeaponLongBursts | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV burst flag. |
| SetWeaponLongBursts | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV burst flag. |
| GetWeaponFlags1 | FusionPapyrus native | mapped | `Fusion:NVSE.GetWeaponFlags1({arg0})` |
| GetWeaponFlags2 | FusionPapyrus native | mapped | `Fusion:NVSE.GetWeaponFlags2({arg0})` |
| SetWeaponFlags1 | FusionPapyrus native | mapped | `Fusion:NVSE.SetWeaponFlags1({arg0}, {arg1})` |
| SetWeaponFlags2 | FusionPapyrus native | mapped | `Fusion:NVSE.SetWeaponFlags2({arg0}, {arg1})` |
| GetEquippedWeaponModFlags | FusionPapyrus native | mapped | `Fusion:NVSE.GetEquippedWeaponModFlags({self} as Actor)` |
| SetEquippedWeaponModFlags | FusionPapyrus native | mapped | `Fusion:NVSE.SetEquippedWeaponModFlags({self} as Actor, {arg0})` |
| GetWeaponItemModEffect | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE ObjectReference.GetAllMods() / Actor.GetWornItemMods(slot) and ObjectMod.GetPropertyModifiers() (Fallout 4 OMODs replace FNV's three weapon-mod slots)) |
| GetWeaponItemModValue1 | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE ObjectReference.GetAllMods() / Actor.GetWornItemMods(slot) and ObjectMod.GetPropertyModifiers() (Fallout 4 OMODs replace FNV's three weapon-mod slots)) |
| GetWeaponItemModValue2 | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE ObjectReference.GetAllMods() / Actor.GetWornItemMods(slot) and ObjectMod.GetPropertyModifiers() (Fallout 4 OMODs replace FNV's three weapon-mod slots)) |
| AddItemOwnership | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ObjectReference.AddItem(item, count) then SetActorOwner/SetFactionOwner on dropped references (inventory stacks keep no owner in Papyrus)) |
| AddItemHealthPercentOwner | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ObjectReference.AddItem(item, count) then SetActorOwner/SetFactionOwner on dropped references (inventory stacks keep no owner in Papyrus)) |
| GetTokenValue | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE token items storing data in item health/ownership; store data in script properties or the NVSE array store. |
| SetTokenValue | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE token items storing data in item health/ownership; store data in script properties or the NVSE array store. |
| GetTokenRef | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE token items storing data in item health/ownership; store data in script properties or the NVSE array store. |
| SetTokenRef | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE token items storing data in item health/ownership; store data in script properties or the NVSE array store. |
| SetTokenValueAndRef | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE token items storing data in item health/ownership; store data in script properties or the NVSE array store. |
| GetPaired | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV paired-weapon check; Fallout 4 has no paired items. |
| PickOneOf | Papyrus emulation | mapped | `Fusion:NVSE.PickOneOf({self}, {arg0} as FormList)` |
| IsPlayable | FusionPapyrus native | mapped | `Fusion:NVSE.IsPlayable({arg0})` |
| SetIsPlayable | pending | stub | library pending: Non-playable flag of armor/weapon records (record flag bit 2); trivial native, not yet added. |
| GetEquipmentSlotsMask | FusionPapyrus native | mapped | `Fusion:NVSE.GetEquipmentSlotsMask({arg0})` |
| SetEquipmentSlotsMask | FusionPapyrus native | mapped | `Fusion:NVSE.SetEquipmentSlotsMask({arg0}, {arg1})` |
| EquipItem2 | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Actor.EquipItem(item, abPreventRemoval, abSilent)) |
| EquipMe | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Act on NVSE inventory references; use Actor.EquipItem/UnequipItem/IsEquipped(item). |
| UnequipMe | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Act on NVSE inventory references; use Actor.EquipItem/UnequipItem/IsEquipped(item). |
| IsEquipped | Papyrus emulation | mapped | `Fusion:NVSE.IsEquipped({self})` |
| SetHotkeyItem | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE FavoritesManager.GetFavorites()/SetFavorites() (Fallout 4 has 12 favorites slots)) |
| ClearHotkey | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE FavoritesManager.GetFavorites()/SetFavorites() (Fallout 4 has 12 favorites slots)) |
| GetEquipmentBipedMask | FusionPapyrus native | mapped | `Fusion:NVSE.GetEquipmentBipedMask({arg0})` |
| SetEquipmentBipedMask | FusionPapyrus native | mapped | `Fusion:NVSE.SetEquipmentBipedMask({arg0}, {arg1})` |
| GetWeaponRegenRate | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV recharging-weapon rate. |
| SetWeaponRegenRate | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV recharging-weapon rate. |
| HasAmmoEquipped | Papyrus emulation | mapped | `Fusion:NVSE.HasAmmoEquipped({self} as Actor, {arg0} as Ammo)` |
| GetEquippedWeaponCanUseAmmo | Papyrus emulation | mapped | `Fusion:NVSE.GetEquippedWeaponCanUseAmmo({self} as Actor, {arg0} as Ammo)` |
| IsEquippedAmmoInList | Papyrus emulation | mapped | `Fusion:NVSE.IsEquippedAmmoInList({self} as Actor, {arg0} as FormList)` |
| GetEquippedWeaponUsesAmmoList | Papyrus emulation | mapped | `Fusion:NVSE.GetEquippedWeaponUsesAmmoList({self} as Actor, {arg0} as FormList)` |
| GetWeaponCanUseAmmo | Papyrus emulation | mapped | `Fusion:NVSE.GetWeaponCanUseAmmo({arg0} as Ammo, {arg1} as Weapon)` |
| SetAmmoConsumedPercent | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV ammo-recovery percentage; Fallout 4 has none. |
| RemoveMeIR | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE inventory references (temporary refs to items in a container); Papyrus has none. Use F4SE GetInventoryItems + RemoveItem/DropObject/AddItem. |
| CopyIR | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE inventory references (temporary refs to items in a container); Papyrus has none. Use F4SE GetInventoryItems + RemoveItem/DropObject/AddItem. |
| CreateTempRef | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE inventory references (temporary refs to items in a container); Papyrus has none. Use F4SE GetInventoryItems + RemoveItem/DropObject/AddItem. |
| GetFirstRefForItem | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE inventory references (temporary refs to items in a container); Papyrus has none. Use F4SE GetInventoryItems + RemoveItem/DropObject/AddItem. |
| GetNextRefForItem | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE inventory references (temporary refs to items in a container); Papyrus has none. Use F4SE GetInventoryItems + RemoveItem/DropObject/AddItem. |
| GetInvRefsForItem | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE inventory references (temporary refs to items in a container); Papyrus has none. Use F4SE GetInventoryItems + RemoveItem/DropObject/AddItem. |
| IsInventoryRef | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE inventory references (temporary refs to items in a container); Papyrus has none. Use F4SE GetInventoryItems + RemoveItem/DropObject/AddItem. |
| CopyIRAlt | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE inventory references (temporary refs to items in a container); Papyrus has none. Use F4SE GetInventoryItems + RemoveItem/DropObject/AddItem. |
| ListGetCount | Fallout 4 / F4SE equivalent | mapped | `({arg0} as FormList).GetSize()` |
| ListGetNthForm | Fallout 4 / F4SE equivalent | mapped | `({arg0} as FormList).GetAt({arg1})` |
| ListGetFormIndex | Fallout 4 / F4SE equivalent | mapped | `({arg0} as FormList).Find({self})` |
| ListAddForm | Fallout 4 / F4SE equivalent | mapped | `({arg0} as FormList).AddForm({arg1})` |
| ListAddReference | Papyrus emulation | mapped | `Fusion:NVSE.ListAddReference({arg0} as FormList, {self}, {arg1}, {arg2})` |
| ListRemoveNthForm | Papyrus emulation | mapped | `Fusion:NVSE.ListRemoveNthForm({arg0} as FormList, {arg1})` |
| ListRemoveForm | Papyrus emulation | mapped | `Fusion:NVSE.ListRemoveForm({arg0} as FormList, {arg1})` |
| ListReplaceNthForm | pending | stub | library pending: BGSListForm array edit; Papyrus can only add/remove script-added forms. |
| ListReplaceForm | pending | stub | library pending: BGSListForm array edit; Papyrus can only add/remove script-added forms. |
| ListClear | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: FormList.Revert() (removes script-added forms only)) |
| IsRefInList | Fallout 4 / F4SE equivalent | mapped | `(Math.Max(({arg0} as FormList).Find({self}), ({arg0} as FormList).Find({self}.GetBaseObject())) as Int)` |
| ForEachInList | converter construct | stub | converter lowering: Takes a UDF: the converter inlines a loop over ar_Keys/ar_Get*At (or FormList.GetAt) that calls the converted function. |
| ListGetSaveBakedObjectCount | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV save-baked form-list/leveled-list counters. |
| GetNumLevSaveBakedItems | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV save-baked form-list/leveled-list counters. |
| Exp | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Math.Exp(x)) |
| Log10 | FusionPapyrus native | mapped | `Fusion:NVSE.Log10({arg0})` |
| Floor | Fallout 4 / F4SE equivalent | mapped | `Math.Floor({arg0})` |
| Ceil | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Math.Ceiling(x) (Int result)) |
| LeftShift | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Math.LeftShift(v, n)) |
| RightShift | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Math.RightShift(v, n)) |
| LogicalAnd | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Math.LogicalAnd(a, b)) |
| LogicalOr | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Math.LogicalOr(a, b)) |
| LogicalXor | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Math.LogicalXor(a, b)) |
| LogicalNot | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Math.LogicalNot(a)) |
| Pow | Fallout 4 / F4SE equivalent | mapped | `Math.pow({arg0}, {arg1})` |
| Fmod | FusionPapyrus native | mapped | `Fusion:NVSE.Fmod({arg0}, {arg1}, {arg2})` |
| Rand | Papyrus emulation | mapped | `Fusion:NVSE.Rand({arg0}, {arg1})` |
| ClearBit | FusionPapyrus native | mapped | `Fusion:NVSE.ClearBit({arg0}, {arg1})` |
| SetBit | FusionPapyrus native | mapped | `Fusion:NVSE.SetBit({arg0}, {arg1}, {arg2})` |
| GetBit | FusionPapyrus native | mapped | `Fusion:NVSE.GetBit({arg0}, {arg1})` |
| ATan2 | FusionPapyrus native | mapped | `Fusion:NVSE.ATan2({arg0}, {arg1})` |
| Sinh | FusionPapyrus native | mapped | `Fusion:NVSE.Sinh({arg0})` |
| Cosh | FusionPapyrus native | mapped | `Fusion:NVSE.Cosh({arg0})` |
| Tanh | FusionPapyrus native | mapped | `Fusion:NVSE.Tanh({arg0})` |
| dSin | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Math.sin(deg) (FO4 trig is in degrees)) |
| dCos | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Math.cos(deg)) |
| dTan | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Math.tan(deg)) |
| dASin | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Math.asin(x) (degrees)) |
| dACos | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Math.acos(x) (degrees)) |
| dATan | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Math.atan(x) (degrees)) |
| dATan2 | FusionPapyrus native | mapped | `Fusion:NVSE.dATan2({arg0}, {arg1})` |
| dSinh | FusionPapyrus native | mapped | `Fusion:NVSE.dSinh({arg0})` |
| dCosh | FusionPapyrus native | mapped | `Fusion:NVSE.dCosh({arg0})` |
| dTanh | FusionPapyrus native | mapped | `Fusion:NVSE.dTanh({arg0})` |
| GetAgeClass | pending | stub | library pending: FNV derives it from the race name (child/old); Fallout 4: Actor.IsChild() covers child only. |
| GetRespawn | pending | stub | library pending: TESNPC/ACBS respawn flag; flag bit not yet confirmed for Fallout 4. |
| SetRespawn | pending | stub | library pending: TESNPC/ACBS respawn flag; flag bit not yet confirmed for Fallout 4. |
| GetPermanent | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV reference 'permanent' flag (NavMesh persistence) has no Fallout 4 runtime meaning. |
| SetPermanent | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV reference 'permanent' flag (NavMesh persistence) has no Fallout 4 runtime meaning. |
| GetRace | Fallout 4 / F4SE equivalent | mapped | `({self} as Actor).GetRace()` |
| GetRaceName | FusionPapyrus native | mapped | `Fusion:NVSE.GetRaceName({arg0} as Actor)` |
| GetPerkRank | FusionPapyrus native | mapped | `Fusion:NVSE.GetPerkRank({arg0} as Perk, {arg1} as Actor)` |
| GetAltPerkRank | Papyrus emulation | mapped | `Fusion:NVSE.GetAltPerkRank({arg0} as Perk, {arg1} as Actor)` |
| GetRaceHairs | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV races list hair/eyes forms; Fallout 4 uses head-part lists in the race's chargen data (see F4SE ActorBase.GetHeadParts). |
| GetRaceEyes | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV races list hair/eyes forms; Fallout 4 uses head-part lists in the race's chargen data (see F4SE ActorBase.GetHeadParts). |
| GetBaseSpellListSpells | pending | stub | library pending: Read from TESSpellList / TESAIForm on the base; arrays via the NVSE array store. |
| GetBaseSpellListLevSpells | pending | stub | library pending: Read from TESSpellList / TESAIForm on the base; arrays via the NVSE array store. |
| GetBasePackages | pending | stub | library pending: Read from TESSpellList / TESAIForm on the base; arrays via the NVSE array store. |
| GetBaseFactions | FusionPapyrus native | mapped | `Fusion:NVSE.GetBaseFactions({arg0} as ActorBase)` |
| GetBaseRanks | FusionPapyrus native | mapped | `Fusion:NVSE.GetBaseRanks({arg0} as ActorBase)` |
| GetActiveFactions | pending | stub | library pending: Base factions plus ExtraFactionChanges; the extra-data layout is not defined in CommonLib. |
| GetActiveRanks | pending | stub | library pending: Base factions plus ExtraFactionChanges; the extra-data layout is not defined in CommonLib. |
| GetFactionRankNames | pending | stub | library pending: TESFaction rank data is not defined in CommonLibF4 (incomplete type); needs the RANK array offsets. |
| GetFactionRankFemaleNames | pending | stub | library pending: TESFaction rank data is not defined in CommonLibF4 (incomplete type); needs the RANK array offsets. |
| GetHeadParts | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE ActorBase.GetHeadParts(bOverlays) -> HeadPart[]) |
| GetLevCreatureRefs | pending | stub | library pending: Leveled-actor entry list (TESLeveledList) to an array. |
| GetLevCharacterRefs | pending | stub | library pending: Leveled-actor entry list (TESLeveledList) to an array. |
| GetListForms | Papyrus emulation | mapped | `Fusion:NVSE.GetListForms({arg0} as FormList)` |
| GenericAddForm | not applicable in Fallout 4 | stub | list 1 (race eyes) with constant race and EYES names in a user mod runner file is baked into the race eyes head parts at conversion; other lists and non-constant calls stay stubs. |
| GenericReplaceForm | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE's numbered generic form-list editor keyed by FNV record layouts. |
| GenericDeleteForm | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE's numbered generic form-list editor keyed by FNV record layouts. |
| GenericGetForm | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE's numbered generic form-list editor keyed by FNV record layouts. |
| GetNthDefaultForm | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE DefaultObject.Get()/Set() and DefaultObject.GetDefaultObject(editorID) (Fallout 4 default objects are named, not numbered)) |
| SetNthDefaultForm | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE DefaultObject.Get()/Set() and DefaultObject.GetDefaultObject(editorID) (Fallout 4 default objects are named, not numbered)) |
| GetDefaultForms | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE DefaultObject.Get()/Set() and DefaultObject.GetDefaultObject(editorID) (Fallout 4 default objects are named, not numbered)) |
| GenericCheckForm | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE's numbered generic form-list editor keyed by FNV record layouts. |
| GetCurrentQuestObjectiveTeleportLinks | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV quest-target teleport links; Fallout 4 quest markers path through the map differently. |
| GetNthAnimation | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV per-base special idle animation list (KFFZ); Fallout 4 uses behavior graphs/subgraphs. |
| AddAnimation | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV per-base special idle animation list (KFFZ); Fallout 4 uses behavior graphs/subgraphs. |
| DelAnimation | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV per-base special idle animation list (KFFZ); Fallout 4 uses behavior graphs/subgraphs. |
| DelAnimations | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV per-base special idle animation list (KFFZ); Fallout 4 uses behavior graphs/subgraphs. |
| GetClass | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ActorBase.GetClass()) |
| GetNameOfClass | FusionPapyrus native | mapped | `Fusion:NVSE.GetNameOfClass({arg0} as ActorBase)` |
| GetDoorSound | pending | stub | library pending: Door open/close sound fields of TESObjectDOOR. |
| FireChallenge | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV challenges do not exist in Fallout 4. |
| GetBaseObject | Fallout 4 / F4SE equivalent | mapped | `{self}.GetBaseObject()` |
| IsPersistent | pending | stub | library pending: Reference persistent form flag; trivial native, not yet added. |
| GetParentCell | Fallout 4 / F4SE equivalent | mapped | `{self}.GetParentCell()` |
| GetParentWorldspace | Fallout 4 / F4SE equivalent | mapped | `{self}.GetWorldSpace()` |
| GetTeleportCell | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ObjectReference.GetTeleportCell()) |
| GetLinkedDoor | pending | stub | library pending: The other side of a load door (ExtraTeleport); not exposed by Papyrus. |
| GetFirstRef | FusionPapyrus native | mapped | `Fusion:NVSE.GetFirstRef({arg0}, {arg1}, {arg2})` |
| GetNextRef | FusionPapyrus native | mapped | `Fusion:NVSE.GetNextRef()` |
| GetNumRefs | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ObjectReference.FindAllReferencesOfType(base, radius) / FindAllReferencesWithKeyword; Game.FindClosestReferenceOfType (FNV cell-iteration by form type needs a native, pending)) |
| GetFirstRefInCell | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ObjectReference.FindAllReferencesOfType(base, radius) / FindAllReferencesWithKeyword; Game.FindClosestReferenceOfType (FNV cell-iteration by form type needs a native, pending)) |
| GetNumRefsInCell | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ObjectReference.FindAllReferencesOfType(base, radius) / FindAllReferencesWithKeyword; Game.FindClosestReferenceOfType (FNV cell-iteration by form type needs a native, pending)) |
| GetRefCount | pending | stub | library pending: ExtraCount of a reference. |
| SetRefCount | FusionPapyrus native | mapped | `Fusion:NVSE.SetRefCount({self}, {arg0})` |
| GetOpenKey | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ObjectReference.GetKey()) |
| GetOwner | Papyrus emulation | mapped | `Fusion:NVSE.GetOwner({self})` |
| GetParentCellOwner | Papyrus emulation | mapped | `Fusion:NVSE.GetParentCellOwner({self})` |
| GetOwningFactionRequiredRank | pending | stub | library pending: ExtraRankOwnership; Papyrus exposes owners only. |
| GetParentCellOwningFactionRequiredRank | pending | stub | library pending: ExtraRankOwnership; Papyrus exposes owners only. |
| GetActorBaseFlagsLow | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Raw FNV ACBS flag words; Fallout 4's ACBS bits differ. Use ActorBase.IsEssential/SetEssential, IsProtected, IsUnique, GetSex. |
| SetActorBaseFlagsLow | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Raw FNV ACBS flag words; Fallout 4's ACBS bits differ. Use ActorBase.IsEssential/SetEssential, IsProtected, IsUnique, GetSex. |
| GetActorBaseFlagsHigh | Papyrus emulation | mapped | `Fusion:NVSE.GetActorBaseFlagsHigh({arg0} as ActorBase)` |
| SetActorBaseFlagsHigh | Papyrus emulation | mapped | `Fusion:NVSE.SetActorBaseFlagsHigh({arg0}, {arg1} as ActorBase)` |
| HasOwnership | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ObjectReference.GetActorOwner/GetFactionOwner (owned) and Actor.IsInFaction(owner)) |
| IsOwned | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ObjectReference.GetActorOwner/GetFactionOwner (owned) and Actor.IsInFaction(owner)) |
| SetOwningFactionRequiredRank | pending | stub | library pending: ExtraRankOwnership; Papyrus exposes owners only. |
| GetBaseForm | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Actor.GetLeveledActorBase() (leveled) / GetBaseObject()) |
| SetOpenKey | FusionPapyrus native | mapped | `Fusion:NVSE.SetOpenKey({self}, {arg0} as Key)` |
| ClearOpenKey | pending | stub | library pending: ExtraLock key of a reference. |
| SetEyes | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| GetEyes | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| SetHair | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| GetHair | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| GetHairLength | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| SetHairLength | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| GetHairColor | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| SetHairColor | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| GetNPCWeight | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE ActorBase.GetBodyWeight()/SetBodyWeight(BodyWeight) (three-axis body morph, not one weight)) |
| SetNPCWeight | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE ActorBase.GetBodyWeight()/SetBodyWeight(BodyWeight) (three-axis body morph, not one weight)) |
| GetNPCHeight | Fallout 4 / F4SE equivalent | mapped | `{self}.GetScale()` |
| SetNPCHeight | Fallout 4 / F4SE equivalent | mapped | `{self}.SetScale({arg0})` |
| Update3D | FusionPapyrus native | mapped | `Fusion:NVSE.Update3D({self})` |
| IsPlayerSwimming | FusionPapyrus native | mapped | `Fusion:NVSE.IsPlayerSwimming()` |
| GetTFC | pending | stub | library pending: Free-camera state of PlayerCamera; needs the camera state ID (F4SE Game.GetCameraState() reports it). |
| GetRefs | FusionPapyrus native | mapped | `Fusion:NVSE.GetRefs({arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5})` |
| GetRefsInCell | FusionPapyrus native | mapped | `Fusion:NVSE.GetRefsInCell({arg0} as Cell, {arg1}, {arg2}, {arg3}, {arg4}, {arg5}, {arg6})` |
| GetInGrid | FusionPapyrus native | mapped | `Fusion:NVSE.GetInGrid({arg0}, {arg1}, {arg2})` |
| GetInGridInCell | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ObjectReference.FindAllReferencesOfType(base, radius) / FindAllReferencesWithKeyword; Game.FindClosestReferenceOfType (FNV cell-iteration by form type needs a native, pending)) |
| GetFlagsLow | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Raw FNV ACBS flag words; Fallout 4's ACBS bits differ. Use ActorBase.IsEssential/SetEssential, IsProtected, IsUnique, GetSex. |
| SetFlagsLow | FusionPapyrus native | mapped | `Fusion:NVSE.SetFlagsLow({arg0}, {arg1})` |
| GetFlagsHigh | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Raw FNV ACBS flag words; Fallout 4's ACBS bits differ. Use ActorBase.IsEssential/SetEssential, IsProtected, IsUnique, GetSex. |
| SetFlagsHigh | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Raw FNV ACBS flag words; Fallout 4's ACBS bits differ. Use ActorBase.IsEssential/SetEssential, IsProtected, IsUnique, GetSex. |
| IsLoadDoor | pending | stub | library pending: ExtraTeleport data of a door reference. |
| GetDoorTeleportX | pending | stub | library pending: ExtraTeleport data of a door reference. |
| GetDoorTeleportY | pending | stub | library pending: ExtraTeleport data of a door reference. |
| GetDoorTeleportZ | pending | stub | library pending: ExtraTeleport data of a door reference. |
| GetDoorTeleportRot | pending | stub | library pending: ExtraTeleport data of a door reference. |
| SetDoorTeleport | pending | stub | library pending: ExtraTeleport data of a door reference. |
| GetEyesFlags | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| SetEyesFlags | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| GetHairFlags | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| SetHairFlags | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV EYES/HAIR forms; Fallout 4 faces are head parts and morphs (F4SE ActorBase.GetHeadParts, Actor.ChangeHeadPart). |
| GetActorFIKstatus | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV foot IK flag; Fallout 4 IK is behavior-graph driven (Debug.SetFootIK is player-only). |
| SetActorFIKstatus | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV foot IK flag; Fallout 4 IK is behavior-graph driven (Debug.SetFootIK is player-only). |
| HasEffectShader | FusionPapyrus native | mapped | `Fusion:NVSE.HasEffectShader({self}, {arg0} as EffectShader)` |
| SetEditorID | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Fallout 4 does not keep editor IDs for most forms at run time. |
| CreateFormList | pending | stub | library pending: Creating forms at run time needs IFormFactory; not yet added. |
| GetHeadingAngleX | pending | stub | library pending: Pitch angle towards another reference; vanilla GetHeadingAngle covers yaw only. |
| EvaluateInventory | pending | stub | library pending: Re-evaluate equipment (Actor::ResetInventory); F4SE Actor.QueueUpdate(True) is the closest. |
| GetDialogueTarget | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Actor.GetDialogueTarget()) |
| GetDialogueSubject | pending | stub | library pending: Current dialogue participants from MenuTopicManager; not exposed by Papyrus. |
| GetDialogueSpeaker | pending | stub | library pending: Current dialogue participants from MenuTopicManager; not exposed by Papyrus. |
| SetPackageLocationReference | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV PACK location/target fields; Fallout 4 packages are procedure trees with data inputs (use package aliases/data in the CK). |
| GetCurrentPackage | Fallout 4 / F4SE equivalent | mapped | `({self} as Actor).GetCurrentPackage()` |
| GetPackageLocation | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV PACK location/target fields; Fallout 4 packages are procedure trees with data inputs (use package aliases/data in the CK). |
| GetPackageCount | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV base AI package list editing; Fallout 4 drives packages through aliases (ReferenceAlias packages) and ActorBase package templates. |
| GetNthPackage | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV base AI package list editing; Fallout 4 drives packages through aliases (ReferenceAlias packages) and ActorBase package templates. |
| SetNthPackage | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV base AI package list editing; Fallout 4 drives packages through aliases (ReferenceAlias packages) and ActorBase package templates. |
| AddPackageAt | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV base AI package list editing; Fallout 4 drives packages through aliases (ReferenceAlias packages) and ActorBase package templates. |
| RemovePackageAt | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV base AI package list editing; Fallout 4 drives packages through aliases (ReferenceAlias packages) and ActorBase package templates. |
| RemoveAllPackages | FusionPapyrus native | mapped | `Fusion:NVSE.RemoveAllPackages({arg0})` |
| SetPackageTargetReference | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV PACK location/target fields; Fallout 4 packages are procedure trees with data inputs (use package aliases/data in the CK). |
| SetPackageTargetCount | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV PACK location/target fields; Fallout 4 packages are procedure trees with data inputs (use package aliases/data in the CK). |
| GetPackageTargetCount | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV PACK location/target fields; Fallout 4 packages are procedure trees with data inputs (use package aliases/data in the CK). |
| SetPackageLocationRadius | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV PACK location/target fields; Fallout 4 packages are procedure trees with data inputs (use package aliases/data in the CK). |
| GetPackageLocationRadius | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV PACK location/target fields; Fallout 4 packages are procedure trees with data inputs (use package aliases/data in the CK). |
| IsPluginInstalled | Papyrus emulation | mapped | `Fusion:NVSE.IsPluginInstalled({arg0})` |
| GetPluginVersion | Papyrus emulation | mapped | `Fusion:NVSE.GetPluginVersion({arg0})` |
| ReloadPluginConfig | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE plugin config reload; NVSE plugins do not exist in Fallout 4. |
| GetQuestObjectiveCount | pending | stub | library pending: Needs TESQuest objective list layout (BGSQuestObjective array) in CommonLib; Papyrus exposes per-index objective state only. |
| GetNthQuestObjective | pending | stub | library pending: Needs TESQuest objective list layout (BGSQuestObjective array) in CommonLib; Papyrus exposes per-index objective state only. |
| GetCurrentObjective | pending | stub | library pending: Needs TESQuest objective list layout (BGSQuestObjective array) in CommonLib; Papyrus exposes per-index objective state only. |
| SetCurrentQuest | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: Quest.SetActive(True)) |
| IsScripted | FusionPapyrus native | mapped | `Fusion:NVSE.IsScripted({arg0})` |
| GetScript | FusionPapyrus native | mapped | `Fusion:NVSE.GetScript({arg0})` |
| RemoveScript | FusionPapyrus native | mapped | `Fusion:NVSE.RemoveScript({arg0})` |
| SetScript | FusionPapyrus native | stub | not in the library spec |
| IsFormValid | Papyrus emulation | mapped | `Fusion:NVSE.IsFormValid({arg0})` |
| IsReference | Papyrus emulation | mapped | `Fusion:NVSE.IsReference({self})` |
| GetVariable | FusionPapyrus native | mapped | `Fusion:NVSE.GetVariable({self}, {arg0})` |
| HasVariable | FusionPapyrus native | mapped | `Fusion:NVSE.HasVariable({self}, {arg0})` |
| GetRefVariable | Fallout 4 / F4SE equivalent | mapped | `Fusion:NVSE.GetVariableForm({self}, {arg0})` |
| GetArrayVariable | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ScriptObject.GetPropertyValue(name) on the converted script (variables become properties); HasVariable -> converter knows the script's properties) |
| CompareScripts | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Introspection of compiled GECK bytecode; Papyrus scripts have no such runtime objects. |
| ResetAllVariables | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Introspection of compiled GECK bytecode; Papyrus scripts have no such runtime objects. |
| GetNumExplicitRefs | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Introspection of compiled GECK bytecode; Papyrus scripts have no such runtime objects. |
| GetNthExplicitRef | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Introspection of compiled GECK bytecode; Papyrus scripts have no such runtime objects. |
| RunScript | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Introspection of compiled GECK bytecode; Papyrus scripts have no such runtime objects. |
| GetCurrentScript | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Introspection of compiled GECK bytecode; Papyrus scripts have no such runtime objects. |
| GetCallingScript | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Introspection of compiled GECK bytecode; Papyrus scripts have no such runtime objects. |
| SetVariable | FusionPapyrus native | mapped | `Fusion:NVSE.SetVariable({self}, {arg0}, {arg1})` |
| SetRefVariable | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ScriptObject.SetPropertyValue(name, value)) |
| SetEventHandler | FusionPapyrus native | stub | not in the library spec |
| RemoveEventHandler | FusionPapyrus native | stub | not in the library spec |
| GetCurrentEventName | converter construct | stub | converter lowering: Each Fallout 4 event has its own handler; the name is static. |
| DispatchEvent | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ScriptObject.SendCustomEvent(name, args) on a declared CustomEvent) |
| CallAfterSeconds_OLD | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ScriptObject.StartTimer(seconds, id) + OnTimer) |
| CallWhile_OLD | converter construct | stub | converter lowering: Polling loop: StartTimer re-armed in OnTimer until the condition/time ends (Papyrus has no per-frame callback). |
| CallForSeconds_OLD | converter construct | stub | converter lowering: Polling loop: StartTimer re-armed in OnTimer until the condition/time ends (Papyrus has no per-frame callback). |
| DecompileScript | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Introspection of compiled GECK bytecode; Papyrus scripts have no such runtime objects. |
| HasScriptCommand | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Introspection of compiled GECK bytecode; Papyrus scripts have no such runtime objects. |
| GetCommandOpcode | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Introspection of compiled GECK bytecode; Papyrus scripts have no such runtime objects. |
| CallWhen_OLD | converter construct | stub | converter lowering: Polling loop: StartTimer re-armed in OnTimer until the condition/time ends (Papyrus has no per-frame callback). |
| TernaryUDF | converter construct | stub | converter lowering: If/Else around the two branches. |
| CallAfterSeconds | Fallout 4 / F4SE equivalent | stub | takes a user-defined function: converter (lowering) work (StartTimer + OnTimer) |
| CallForSeconds | converter construct | stub | converter lowering: Polling loop: StartTimer re-armed in OnTimer until the condition/time ends (Papyrus has no per-frame callback). |
| CallWhile | converter construct | stub | converter lowering: Polling loop: StartTimer re-armed in OnTimer until the condition/time ends (Papyrus has no per-frame callback). |
| CallWhen | converter construct | stub | converter lowering: Polling loop: StartTimer re-armed in OnTimer until the condition/time ends (Papyrus has no per-frame callback). |
| DispatchEventAlt | FusionPapyrus native | mapped | `Fusion:NVSE.DispatchEventAlt({arg0})` |
| DumpEventHandlers | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE event-handler registry introspection; Fallout 4 event registrations are not enumerable. |
| GetEventHandlers | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE event-handler registry introspection; Fallout 4 event registrations are not enumerable. |
| SetEventHandlerAlt | converter construct | stub | converter lowering: Map NVSE events to Fallout 4 events: OnHit/OnDeath/OnActivate etc. via RegisterForRemoteEvent, OnLoadGame -> Actor.OnPlayerLoadGame, user events -> RegisterForCustomEvent. |
| CallWhilePerSeconds | converter construct | stub | converter lowering: Polling loop: StartTimer re-armed in OnTimer until the condition/time ends (Papyrus has no per-frame callback). |
| CallAfterFrames | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: StartTimer(frames / 60.0, id) (no per-frame callback in Papyrus)) |
| GetSoldItemInvRef | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE OnSell inventory reference; Fallout 4 has no sell event handle. |
| IsEventHandlerFirst | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE event-handler registry introspection; Fallout 4 event registrations are not enumerable. |
| IsEventHandlerLast | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE event-handler registry introspection; Fallout 4 event registrations are not enumerable. |
| GetHigherPriorityEventHandlers | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE event-handler registry introspection; Fallout 4 event registrations are not enumerable. |
| GetLowerPriorityEventHandlers | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE event-handler registry introspection; Fallout 4 event registrations are not enumerable. |
| CompileScript | FusionPapyrus native | mapped | `Fusion:NVSE.CompileScript({arg0})` |
| DumpCommandWikiDoc | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE command-table documentation dump; no Papyrus meaning. |
| DumpCommandWikiDocs | not applicable in Fallout 4 | stub | not applicable in Fallout 4: NVSE command-table documentation dump; no Papyrus meaning. |
| Ternary | converter construct | stub | converter lowering: If/Else around the two branches. |
| MatchesAnyOf | converter construct | stub | converter lowering: Chain of == comparisons. |
| GetStringVariable | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ScriptObject.GetPropertyValue(name) on the converted script (variables become properties); HasVariable -> converter knows the script's properties) |
| SetStringVariable | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ScriptObject.SetPropertyValue(name, value)) |
| Jmp_If_True | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Internal NVSE bytecode helpers, never written by mod authors. |
| Jmp_If_False | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Internal NVSE bytecode helpers, never written by mod authors. |
| Jmp | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Internal NVSE bytecode helpers, never written by mod authors. |
| Label | converter construct | stub | converter lowering: No goto in Papyrus: the converter rewrites Label/Goto loops into While loops. |
| Goto | converter construct | stub | converter lowering: No goto in Papyrus: the converter rewrites Label/Goto loops into While loops. |
| Let | converter construct | syntax | `let x := v`, `let a[k] := v`, compound `+= -= *= /= ^= %=` -> assignment (arrays through ar_Assign / ar_SetAt) |
| eval | converter construct | syntax | `eval` / `if eval (...)` -> the expression itself |
| while | converter construct | syntax | `while ... loop` -> Papyrus `While` |
| loop | converter construct | syntax | closes `while` / `foreach` |
| ForEach | converter construct | syntax | `foreach e <- arr` -> While over ar_Keys with the {key, value} element map; `foreach c <- s` walks characters |
| continue | converter construct | syntax | Bool flag; the rest of the pass is guarded |
| break | converter construct | syntax | Bool flag in the loop condition; the rest of the pass is guarded |
| ToString | converter construct | syntax | `$x` / `ToString x` -> `x as String`; forms -> sv_Construct("%n", x) |
| Print | FusionPapyrus native | mapped | `Fusion:NVSE.Print({arg0})` |
| testexpr | converter construct | stub | converter lowering: converter: `testexpr(let x := y)` as a statement runs the assignment (Papyrus raises no expression errors to test). |
| TypeOf | converter construct | syntax | `TypeOf a[k]` -> ar_TypeAt(a, k) |
| Function | converter construct | syntax | `Begin Function {args}` -> `<T> Function Call(args) Global` on the UDF script |
| Call | converter construct | syntax | `call Udf args` -> `<UDF class>.Call(args)` (UDF bound from the SCRO SCPT); unresolved UDF -> stub |
| SetFunctionValue | converter construct | syntax | assigns the UDF result, returned at the end of `Call` |
| GetUserTime | FusionPapyrus native | mapped | `Fusion:NVSE.GetUserTime()` |
| GetModLocalData | FusionPapyrus native | mapped | `Fusion:NVSE.GetModLocalData({arg0})` |
| SetModLocalData | FusionPapyrus native | mapped | `Fusion:NVSE.SetModLocalData({arg0}, {arg1})` |
| ModLocalDataExists | FusionPapyrus native | mapped | `Fusion:NVSE.ModLocalDataExists({arg0})` |
| RemoveModLocalData | FusionPapyrus native | mapped | `Fusion:NVSE.RemoveModLocalData({arg0})` |
| GetAllModLocalData | FusionPapyrus native | mapped | `Fusion:NVSE.GetAllModLocalData()` |
| @PushExecutionContext | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Internal NVSE bytecode helpers, never written by mod authors. |
| @PopExecutionContext | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Internal NVSE bytecode helpers, never written by mod authors. |
| PrintDebug | FusionPapyrus native | mapped | `Fusion:NVSE.PrintDebug({arg0})` |
| PrintF | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Writes arbitrary files from a script: not provided (unsafe). Use PrintToConsole / Debug.TraceUser. |
| PrintDebugF | not applicable in Fallout 4 | stub | not applicable in Fallout 4: Writes arbitrary files from a script: not provided (unsafe). Use PrintToConsole / Debug.TraceUser. |
| PrintVar | converter construct | stub | converter lowering: PrintToConsole("name: " + value) per variable (names are known statically). |
| CallFunctionCond | converter construct | stub | converter lowering: The converter expands the FormList of UDFs into direct calls (UDF scripts become functions). |
| Assert | converter construct | stub | converter lowering: Debug.Trace when the condition fails. |
| GetSelfAlt_OLD | converter construct | stub | converter lowering: Self / the converted script's reference. |
| DebugPrintVar | converter construct | stub | converter lowering: PrintToConsole("name: " + value) per variable (names are known statically). |
| GetSelfAlt | converter construct | stub | converter lowering: Self / the converted script's reference. |
| ForEachAlt | converter construct | stub | converter lowering: Loop over ar_Keys(arr) with ar_Get*At, or over a string's characters with sv_GetChar/sv_Length. |
| PluginVersion | converter construct | stub | converter lowering: Compile-time requirement marker; dropped. |
| sv_Destruct | converter construct | dropped | comment (no-op in Papyrus) |
| sv_Construct | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Construct({arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5}, {arg6}, {arg7}, {arg8}, {arg9}, {arg10}, {arg11}, {arg12}, {arg13}, {arg14}, {arg15}, {arg16}, {arg17}, {arg18}, {arg19}, {arg20})` |
| sv_Set | converter construct | stub | converter lowering: `sv_Set fmt, var` -> `var = sv_Construct(fmt, ...)`. |
| sv_Compare | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Compare({arg0}, {arg1}, {arg2})` |
| sv_Length | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Length({arg0})` |
| sv_Erase | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Erase({arg0}, {arg1}, {arg2})` |
| sv_SubString | FusionPapyrus native | mapped | `Fusion:NVSE.sv_SubString({arg0}, {arg1}, {arg2})` |
| sv_ToNumeric | FusionPapyrus native | mapped | `Fusion:NVSE.sv_ToNumeric({arg0}, {arg1})` |
| sv_Insert | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Insert({arg0}, {arg1}, {arg2})` |
| sv_Count | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Count({arg0}, {arg1}, {arg2}, {arg3}, {arg4})` |
| sv_Find | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Find({arg0}, {arg1}, {arg2}, {arg3}, {arg4})` |
| sv_Replace | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Replace({arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5})` |
| sv_GetChar | FusionPapyrus native | mapped | `Fusion:NVSE.sv_GetChar({arg0}, {arg1})` |
| sv_Split | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Split({arg0}, {arg1}, {arg2})` |
| sv_Percentify | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Percentify({arg0})` |
| sv_ToUpper | FusionPapyrus native | mapped | `Fusion:NVSE.sv_ToUpper({arg0})` |
| sv_ToLower | FusionPapyrus native | mapped | `Fusion:NVSE.sv_ToLower({arg0})` |
| IsLetter | FusionPapyrus native | mapped | `Fusion:NVSE.IsLetter({arg0})` |
| IsDigit | FusionPapyrus native | mapped | `Fusion:NVSE.IsDigit({arg0})` |
| IsPrintable | FusionPapyrus native | mapped | `Fusion:NVSE.IsPrintable({arg0})` |
| IsPunctuation | FusionPapyrus native | mapped | `Fusion:NVSE.IsPunctuation({arg0})` |
| IsUpperCase | FusionPapyrus native | mapped | `Fusion:NVSE.IsUpperCase({arg0})` |
| CharToAscii | FusionPapyrus native | mapped | `Fusion:NVSE.CharToAscii({arg0})` |
| ToUpper | FusionPapyrus native | mapped | `Fusion:NVSE.ToUpper({arg0})` |
| ToLower | FusionPapyrus native | mapped | `Fusion:NVSE.ToLower({arg0})` |
| AsciiToChar | FusionPapyrus native | mapped | `Fusion:NVSE.AsciiToChar({arg0})` |
| NumToHex_OLD | FusionPapyrus native | mapped | `Fusion:NVSE.NumToHex_OLD({arg0}, {arg1})` |
| ToNumber | FusionPapyrus native | mapped | `Fusion:NVSE.ToNumber({arg0}, {arg1}, {arg2})` |
| GetNthModName | FusionPapyrus native | mapped | `Fusion:NVSE.GetNthModName({arg0})` |
| GetName | Fallout 4 / F4SE equivalent | mapped | `{self}.GetBaseObject().GetName()` |
| GetKeyName | FusionPapyrus native | mapped | `Fusion:NVSE.GetKeyName({arg0})` |
| GetFormIDString | FusionPapyrus native | mapped | `Fusion:NVSE.GetFormIDString({arg0})` |
| GetRawFormIDString | FusionPapyrus native | mapped | `Fusion:NVSE.GetRawFormIDString({arg0})` |
| GetFalloutDirectory | FusionPapyrus native | mapped | `Fusion:NVSE.GetFalloutDirectory()` |
| ActorValueToString | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ActorValue.GetName() (F4SE Form.GetName); Fallout 4 actor values are forms, not codes) |
| ActorValueToStringC | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: ActorValue.GetName() (F4SE Form.GetName); Fallout 4 actor values are forms, not codes) |
| GetModelPath | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Form.GetWorldModelPath()) |
| GetIconPath | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Form.GetIconPath()) |
| GetBipedModelPath | FusionPapyrus native | mapped | `Fusion:NVSE.GetBipedModelPath({arg0}, {arg1})` |
| GetBipedIconPath | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV armor male/female world/biped model slots; Fallout 4 armor models live on ArmorAddons (F4SE Armor.GetArmorAddons). |
| GetTexturePath | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV single-texture forms (eyes, hair, climate); Fallout 4 uses TextureSets. |
| SetModelPathEX | Fallout 4 / F4SE equivalent | mapped | `{self}.GetBaseObject().SetWorldModelPath({arg0})` |
| SetIconPathEX | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Form.SetIconPath(path)) |
| SetBipedIconPathEX | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV armor male/female world/biped model slots; Fallout 4 armor models live on ArmorAddons (F4SE Armor.GetArmorAddons). |
| SetBipedModelPathEX | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV armor male/female world/biped model slots; Fallout 4 armor models live on ArmorAddons (F4SE Armor.GetArmorAddons). |
| SetTexturePath | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV single-texture forms (eyes, hair, climate); Fallout 4 uses TextureSets. |
| GetNthFactionRankName | pending | stub | library pending: TESFaction rank data is not defined in CommonLibF4 (incomplete type); needs the RANK array offsets. |
| SetNthFactionRankNameEX | pending | stub | library pending: TESFaction rank data is not defined in CommonLibF4 (incomplete type); needs the RANK array offsets. |
| GetStringGameSetting | FusionPapyrus native | mapped | `Fusion:NVSE.GetStringGameSetting({arg0})` |
| SetStringGameSettingEX_DEPRECATED | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Game.SetGameSettingString(name, value)) |
| GetScopeModelPath | FusionPapyrus native | mapped | `Fusion:NVSE.GetScopeModelPath({arg0})` |
| SetScopeModelPath | FusionPapyrus native | mapped | `Fusion:NVSE.SetScopeModelPath({arg0}, {arg1})` |
| GetStringIniSetting | FusionPapyrus native | mapped | `Fusion:NVSE.GetStringIniSetting({arg0})` |
| SetStringIniSetting_DEPRECATED | converter construct | stub | converter lowering: Deprecated NVSE form of SetStringIniSetting(name, value). |
| sv_Trim | FusionPapyrus native | mapped | `Fusion:NVSE.sv_Trim({arg0})` |
| ValidateRegex | FusionPapyrus native | mapped | `Fusion:NVSE.ValidateRegex({arg0})` |
| IntToBin | FusionPapyrus native | mapped | `Fusion:NVSE.IntToBin({arg0}, {arg1}, {arg2})` |
| NumToHex | FusionPapyrus native | mapped | `Fusion:NVSE.NumToHex({arg0}, {arg1}, {arg2})` |
| SetStringIniSetting | FusionPapyrus native | mapped | `Fusion:NVSE.SetStringIniSetting({arg0}, {arg1})` |
| SetModelPath | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE Form.SetWorldModelPath(path)) |
| GetUIFloat | FusionPapyrus native | mapped | `Fusion:NVSE.GetUIFloat({arg0})` |
| SetUIFloat | FusionPapyrus native | mapped | `Fusion:NVSE.SetUIFloat({arg0}, {arg1})` |
| SetUIString | FusionPapyrus native | mapped | `Fusion:NVSE.SetUIString({arg0}, {arg1})` |
| SortUIListBox | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV XML tile system; Fallout 4 menus are Scaleform. |
| SetUIStringEx | FusionPapyrus native | mapped | `Fusion:NVSE.SetUIStringEx({arg0}, {arg1})` |
| EndVATScam | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV VATS camera; no scripted Fallout 4 equivalent. |
| ShowLevelUpMenu | pending | stub | library pending: Fallout 4 opens the level-up through the Pip-Boy perk chart; no engine call RE'd yet. |
| GetUIFloatAlt | Fallout 4 / F4SE equivalent | mapped | `Fusion:NVSE.GetUIFloat({arg0})` |
| SetUIFloatAlt | Papyrus emulation | mapped | `Fusion:NVSE.SetUIFloatAlt({arg0}, {arg1})` |
| SetUIStringAlt | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE UI.Get / UI.Set / UI.Invoke(menu, AS3 path) on the matching Scaleform menu (paths differ: FNV XML tiles have no direct counterpart)) |
| ModUIFloat | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE UI.Get / UI.Set / UI.Invoke(menu, AS3 path) on the matching Scaleform menu (paths differ: FNV XML tiles have no direct counterpart)) |
| PrintActiveTile | not applicable in Fallout 4 | stub | not applicable in Fallout 4: FNV XML tile system; Fallout 4 menus are Scaleform. |
| GetUIFloatInherited | Fallout 4 / F4SE equivalent | stub | FO4 equivalent not translated yet (fo4: F4SE UI.Get / UI.Set / UI.Invoke(menu, AS3 path) on the matching Scaleform menu (paths differ: FNV XML tiles have no direct counterpart)) |
| V3Length | FusionPapyrus native | mapped | `Fusion:NVSE.V3Length({arg0}, {arg1}, {arg2})` |
| V3Normalize | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| V3Crossproduct | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QFromEuler | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QFromAxisAngle | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QNormalize | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QMultQuatQuat | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QMultQuatVector3 | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QToEuler | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QInterpolate | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| V3NormalizeEx | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| V3CrossproductEx | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QFromEulerEx | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QFromAxisAngleEx | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QNormalizeEx | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QMultQuatQuatEx | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QMultQuatVector3Ex | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QInterpolateEx | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |
| QToEulerEx | FusionPapyrus native | stub | returns Float[]: the command writes the results into named script variables |

## JIP LN commands

| Command | Status | Target / reason |
|---|---|---|
| GetLNVersion | mapped | `Fusion:JIP.GetLNVersion()` |
| FileExists | mapped | `Fusion:JIP.FileExists({arg0}, {arg1})` |
| GetTimeStamp | mapped | `Fusion:JIP.GetTimeStamp()` |
| GetController | stub | FO4 equivalent not translated yet (fo4: Game.UsingGamepad()) |
| IsButtonPressed | mapped | `Fusion:JIP.IsButtonPressed({arg0})` |
| GetLeftStickX | mapped | `Fusion:JIP.GetLeftStickX()` |
| GetLeftStickY | mapped | `Fusion:JIP.GetLeftStickY()` |
| GetRightStickX | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| GetRightStickY | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| GetLeftTrigger | mapped | `Fusion:JIP.GetLeftTrigger()` |
| GetRightTrigger | mapped | `Fusion:JIP.GetRightTrigger()` |
| GetDeadZoneLS | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| GetDeadZoneRS | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| SetDeadZoneLS | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| SetDeadZoneRS | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| GetPressedButtons | mapped | `Fusion:JIP.GetPressedButtons()` |
| GetNVSEVersionFull | mapped | `Fusion:JIP.GetNVSEVersionFull()` |
| GetLoadedType | stub | library pending: needs a data-handler query (FNV form type codes differ from FO4's) |
| ListToArray | mapped | `Fusion:JIP.ListToArray({arg0} as FormList)` |
| GetCombatStyle | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SaveHotkeys | mapped | `Fusion:JIP.SaveHotkeys()` |
| RestoreHotkeys | mapped | `Fusion:JIP.RestoreHotkeys({arg0})` |
| GetBipedModelList | stub | not applicable in Fallout 4: FNV armor biped model lists |
| SetBipedModelList | mapped | `Fusion:JIP.SetBipedModelList({arg0}, {arg1} as FormList)` |
| GetModName | stub | FO4 equivalent not translated yet (fo4: F4SE Game.GetInstalledPlugins()[i].name) |
| HasPerkRank | stub | FO4 equivalent not translated yet (fo4: Fusion:NVSE.GetPerkRank(akPerk, akActor)) |
| SetGlobalValue | mapped | `({arg0} as GlobalVariable).SetValue({arg1})` |
| GetSelfModIndex | stub | not in the library spec |
| LeveledListAddForm | mapped | `statement block` |
| LeveledListRemoveForm | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetLevItemIndexByForm | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetLevItemIndexByLevel | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetChanceNone | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| SetChanceNone | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetNumLevItems | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetNthLevItem | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetNthLevItemLevel | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetNthLevItemCount | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| RemoveNthLevItem | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| LeveledListClear | mapped | `Fusion:JIP.LeveledListClear({arg0})` |
| DumpLevList | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetChanceNoneGlobal | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| ClearAllHotkeys | stub | not applicable in Fallout 4: FNV hotkey slots; FO4 favourites are a different system (Actor.MarkItemAsFavorite) |
| GetMapMarkerRep | stub | not applicable in Fallout 4: FNV reputation markers |
| SetMapMarkerRep | mapped | `Fusion:JIP.SetMapMarkerRep({self}, {arg0})` |
| GetMapMarkerName | stub | FO4 equivalent not translated yet (fo4: ObjectReference.GetDisplayName()) |
| SetMapMarkerName | mapped | `Fusion:JIP.SetMapMarkerName({self}, {arg0})` |
| GetMapMarkerType | stub | library pending: needs ExtraMapMarker accessors |
| SetMapMarkerType | stub | library pending: needs ExtraMapMarker accessors |
| SetMapMarkerVisible | mapped | `statement block` |
| GetMapMarkerHidden | stub | library pending: needs ExtraMapMarker accessors |
| SetMapMarkerHidden | stub | library pending: needs ExtraMapMarker accessors |
| GetMapMarkerTravel | stub | library pending: needs ExtraMapMarker accessors |
| SetMapMarkerTravel | stub | library pending: needs ExtraMapMarker accessors |
| GetFormMods | stub | library pending: needs a data-handler query (FNV form type codes differ from FO4's) |
| IsFormOverridden | stub | library pending: needs a data-handler query (FNV form type codes differ from FO4's) |
| SetPerkRank | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| GetMerchantContainer | stub | library pending: Fusion:Geck.SetMerchantContainer covers the setter; the getter needs the vendor faction's container |
| GetRadioBroadcastType | stub | not applicable in Fallout 4: FNV radio transmitter references; FO4 radio is ObjectReference.MakeRadioReceiver/SetRadioFrequency |
| SetRadioBroadcastType | stub | not applicable in Fallout 4: FNV radio transmitter references; FO4 radio is ObjectReference.MakeRadioReceiver/SetRadioFrequency |
| GetRadioRadius | stub | not applicable in Fallout 4: FNV radio transmitter references; FO4 radio is ObjectReference.MakeRadioReceiver/SetRadioFrequency |
| SetRadioRadius | stub | not applicable in Fallout 4: FNV radio transmitter references; FO4 radio is ObjectReference.MakeRadioReceiver/SetRadioFrequency |
| GetRadioStatic | stub | not applicable in Fallout 4: FNV radio transmitter references; FO4 radio is ObjectReference.MakeRadioReceiver/SetRadioFrequency |
| SetRadioStatic | stub | not applicable in Fallout 4: FNV radio transmitter references; FO4 radio is ObjectReference.MakeRadioReceiver/SetRadioFrequency |
| GetRadioPosRef | stub | not applicable in Fallout 4: FNV radio transmitter references; FO4 radio is ObjectReference.MakeRadioReceiver/SetRadioFrequency |
| SetRadioPosRef | stub | not applicable in Fallout 4: FNV radio transmitter references; FO4 radio is ObjectReference.MakeRadioReceiver/SetRadioFrequency |
| IsRadioRef | stub | not applicable in Fallout 4: FNV radio transmitter references; FO4 radio is ObjectReference.MakeRadioReceiver/SetRadioFrequency |
| Search | stub | library pending: needs a data-handler query (FNV form type codes differ from FO4's) |
| LNGetAggroRadius | stub | not applicable in Fallout 4: FNV aggro radius; FO4 aggression is the Aggression actor value plus the combat style |
| LNSetAggroRadius | stub | not applicable in Fallout 4: FNV aggro radius; FO4 aggression is the Aggression actor value plus the combat style |
| IsMapMarker | stub | library pending: needs ExtraMapMarker accessors |
| GetCellCoords | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetLockedOut | stub | not applicable in Fallout 4: FNV terminal lock/password data; FO4 terminals have no such fields (locks are on the reference) |
| SetLockedOut | stub | not applicable in Fallout 4: FNV terminal lock/password data; FO4 terminals have no such fields (locks are on the reference) |
| GetCreatureType | mapped | `Fusion:JIP.GetCreatureType({arg0})` |
| GetLoadedTypeArray | mapped | `Fusion:JIP.GetLoadedTypeArray({arg0}, {arg1})` |
| GetPasswordNote | stub | not applicable in Fallout 4: FNV terminal lock/password data; FO4 terminals have no such fields (locks are on the reference) |
| SetPasswordNote | stub | not applicable in Fallout 4: FNV terminal lock/password data; FO4 terminals have no such fields (locks are on the reference) |
| GetFormRefs | mapped | `Fusion:JIP.GetFormRefs({arg0}, {arg1})` |
| GetCellLightingTemplate | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetCellLightingTemplate | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetRecipeInputForms | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetRecipeOutputForms | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetRecipeInputCount | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| SetRecipeInputCount | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetRecipeOutputCount | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| SetRecipeOutputCount | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetRecipeRequiredSkill | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| SetRecipeRequiredSkill | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetRecipeRequiredSkillLevel | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| SetRecipeRequiredSkillLevel | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| ReplaceRecipeInputForm | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| ReplaceRecipeOutputForm | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetFormRecipes | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetFormRecipeOutputs | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetWorldspaceParentWorldspace | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetTerminalLock | stub | not applicable in Fallout 4: FNV terminal lock/password data; FO4 terminals have no such fields (locks are on the reference) |
| GetArmorClass | stub | not applicable in Fallout 4: FNV armor weight class; FO4 armor has none |
| IsRaceInList | stub | FO4 equivalent not translated yet (fo4: akList.HasForm(akActor.GetRace())) |
| GetFormFromMod | mapped | `Fusion:JIP.GetFormFromMod({arg0}, {arg1})` |
| GetPerkEntryCount | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| GetNthPerkEntryType | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| GetNthPerkEntryFunction | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| SetNthPerkEntryFunction | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| GetNthPerkEntryForm | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| SetNthPerkEntryForm | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| GetNthPerkEntryValue1 | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| SetNthPerkEntryValue1 | mapped | `Fusion:JIP.SetNthPerkEntryValue1({arg0} as Perk, {arg1}, {arg2})` |
| GetNthPerkEntryValue2 | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| SetNthPerkEntryValue2 | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| GetNthPerkEntryString | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| SetNthPerkEntryString | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| GetActivatorRadioStation | mapped | `Fusion:JIP.GetActivatorRadioStation({arg0})` |
| SetActivatorRadioStation | mapped | `Fusion:JIP.SetActivatorRadioStation({arg0}, {arg1})` |
| GetActivatorPrompt | stub | library pending: needs the Fallout 4 ACTI record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetActivatorPrompt | stub | library pending: needs the Fallout 4 ACTI record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetActivatorWaterType | stub | library pending: needs the Fallout 4 ACTI record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetActivatorWaterType | stub | library pending: needs the Fallout 4 ACTI record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetActiveQuest | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetINIFloat | mapped | `Fusion:JIP.GetINIFloat({arg0}, {arg1})` |
| GetINIString | mapped | `Fusion:JIP.GetINIString({arg0}, {arg1})` |
| SetINIFloat | mapped | `Fusion:JIP.SetINIFloat({arg0}, {arg1}, {arg2})` |
| SetINIString | mapped | `Fusion:JIP.SetINIString({arg0}, {arg1}, {arg2})` |
| GetINISection | mapped | `Fusion:JIP.GetINISection({arg0}, {arg1}, {arg2})` |
| SetINISection | mapped | `Fusion:JIP.SetINISection({arg0}, {arg1}, {arg2})` |
| IsParentActivateOnly | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetLinkedReference | mapped | `{self}.SetLinkedRef(None, None)` |
| SetBaseForm | mapped | `Fusion:JIP.SetBaseForm({self}, {arg0})` |
| GetStringSetting | stub | FO4 equivalent not translated yet (fo4: Game.GetGameSettingString(asName)) |
| SetStringSetting | stub | library pending: needs a data-handler query (FNV form type codes differ from FO4's) |
| GetINISectionNames | mapped | `Fusion:JIP.GetINISectionNames({arg0})` |
| GetRaceVoice | stub | library pending: needs the Fallout 4 RACE record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetRaceVoice | stub | library pending: needs the Fallout 4 RACE record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetRaceAgeRace | stub | not applicable in Fallout 4: FNV age races (old/young variants) |
| SetRaceAgeRace | stub | not applicable in Fallout 4: FNV age races (old/young variants) |
| GetFilesInFolder | mapped | `Fusion:JIP.GetFilesInFolder({arg0}, {arg1})` |
| GetLeveledListFlags | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| SetLeveledListFlags | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetActivatorSoundLooping | stub | library pending: needs the Fallout 4 ACTI record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetActivatorSoundLooping | stub | library pending: needs the Fallout 4 ACTI record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetActivatorSoundActivate | stub | library pending: needs the Fallout 4 ACTI record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetActivatorSoundActivate | stub | library pending: needs the Fallout 4 ACTI record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| EnableButton | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| DisableButton | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| IsButtonDisabled | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| HoldButton | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| ReleaseButton | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| IsButtonHeld | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| IsTrait | stub | not applicable in Fallout 4: FNV traits; Fallout 4 has none |
| GetLoadScreenTexture | stub | not applicable in Fallout 4: FO4 load screens (LSCR) are 3D models with text; no texture/type fields |
| SetLoadScreenTexture | mapped | `Fusion:JIP.SetLoadScreenTexture({arg0}, {arg1})` |
| GetLoadScreenType | stub | not applicable in Fallout 4: FO4 load screens (LSCR) are 3D models with text; no texture/type fields |
| SetLoadScreenType | stub | not applicable in Fallout 4: FO4 load screens (LSCR) are 3D models with text; no texture/type fields |
| GetLoadScreenTypeTextRGB | stub | not applicable in Fallout 4: FO4 load screens (LSCR) are 3D models with text; no texture/type fields |
| SetLoadScreenTypeTextRGB | stub | not applicable in Fallout 4: FO4 load screens (LSCR) are 3D models with text; no texture/type fields |
| CopyFaceGenFrom | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetRace | stub | FO4 equivalent not translated yet (fo4: Actor.SetRace(akRace)) |
| GetFoldersInFolder | mapped | `Fusion:JIP.GetFoldersInFolder({arg0}, {arg1})` |
| EnableTrigger | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| DisableTrigger | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| IsTriggerDisabled | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| HoldTrigger | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| ReleaseTrigger | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| IsTriggerHeld | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| GetPCCanUsePowerArmor | stub | not applicable in Fallout 4: FNV power armor training perk; FO4 power armor needs no training |
| GetIdleAnimPath | mapped | `Fusion:JIP.GetIdleAnimPath({arg0})` |
| SetIdleAnimPath | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| LNGetName | mapped | `{self}.GetBaseObject().GetName()` |
| RemoveINIKey | mapped | `Fusion:JIP.RemoveINIKey({arg0}, {arg1})` |
| RemoveINISection | mapped | `Fusion:JIP.RemoveINISection({arg0}, {arg1})` |
| GetGlobalTimeMultiplier | mapped | `Fusion:JIP.GetGlobalTimeMultiplier()` |
| GetCasinoMaxWinnings | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| SetCasinoMaxWinnings | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| GetCasinoBJPayout | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| SetCasinoBJPayout | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| GetCasinoBJ17Stand | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| SetCasinoBJ17Stand | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| GetCasinoNumDecks | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| SetCasinoNumDecks | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| GetCasinoShufflePercent | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| SetCasinoShufflePercent | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| GetCasinoReelStops | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| SetCasinoReelStops | stub | not applicable in Fallout 4: FNV casino records (CSNO) do not exist in Fallout 4 |
| AddNoteNS | stub | FO4 equivalent not translated yet (fo4: ObjectReference.AddItem(akHolotape, 1, true)) |
| GetCellWaterForm | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWaterFormEffect | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| ar_Cat | mapped | `Fusion:NVSE.ar_Cat({arg0}, {arg1}, {arg2})` |
| GetInventoryWeight | stub | FO4 equivalent not translated yet (fo4: F4SE ObjectReference.GetInventoryWeight()) |
| GetChallengeType | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| GetChallengeThreshold | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| SetChallengeThreshold | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| GetChallengeInterval | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| SetChallengeInterval | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| GetChallengeValue1 | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| SetChallengeValue1 | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| GetChallengeValue2 | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| SetChallengeValue2 | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| GetChallengeValue3 | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| SetChallengeValue3 | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| GetChallengeForm1 | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| SetChallengeForm1 | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| GetChallengeForm2 | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| SetChallengeForm2 | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| GetRecipeCategory | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| SetRecipeCategory | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetRecipeSubcategory | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| SetRecipeSubcategory | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetReferenceFlag | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetReferenceFlag | mapped | `Fusion:JIP.SetReferenceFlag({self}, {arg0}, {arg1})` |
| AddRecipeInputForm | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| AddRecipeOutputForm | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| RemoveRecipeInputForm | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| RemoveRecipeOutputForm | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| AddRecipeCondition | stub | library pending: FNV recipes (RCPE) map to FO4 ConstructibleObject (COBJ); needs COBJ component/condition accessors |
| GetFormFlag | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetFormFlag | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetDistance2D | mapped | `Fusion:JIP.GetDistance2D({self}, {arg0})` |
| GetDistance3D | mapped | `{self}.GetDistance({arg0})` |
| GetIngestibleFlag | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetIngestibleFlag | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| IsSkillMagazine | stub | not applicable in Fallout 4: FNV skill magazines; FO4 magazines are perk books |
| GetServiceFlag | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetServiceFlag | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| LeveledListReplaceForm | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetCellImageSpace | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| PlayerHasKey | stub | FO4 equivalent not translated yet (fo4: Game.GetPlayer().GetItemCount(akLockedRef.GetKey()) > 0) |
| GetCellFlag | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetCellFlag | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| fsqrt | mapped | `Math.sqrt({arg0})` |
| GetCellWaterHeight | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetCellWaterHeight | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetAnimObjectIdle | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetAnimObjectIdle | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetActorTemplateFlag | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetActorTemplateFlag | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| BaseGetItemCount | mapped | `Fusion:JIP.BaseGetItemCount({arg0}, {arg1})` |
| BaseAddItem | stub | library pending: needs an FO4 inventory (BGSInventoryList) accessor |
| BaseRemoveItem | mapped | `Fusion:JIP.BaseRemoveItem({arg0}, {arg1}, {arg2})` |
| LNSetActorTemplate | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| BaseAddItemHealth | stub | not applicable in Fallout 4: FNV item condition in container records |
| LNSetName | mapped | `{arg1}.SetName({arg0})` |
| fSin | stub | FO4 equivalent not translated yet (fo4: Math.Sin(degrees)) |
| fCos | stub | FO4 equivalent not translated yet (fo4: Math.Cos(degrees)) |
| SortFormsByType | stub | library pending: FNV form type codes need a mapping to FO4 form types |
| GetFormCountType | stub | library pending: FNV form type codes need a mapping to FO4 form types |
| GetPickupSound | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetPickupSound | mapped | `Fusion:JIP.SetPickupSound({arg0}, {arg1})` |
| GetPutdownSound | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetPutdownSound | mapped | `Fusion:JIP.SetPutdownSound({arg0}, {arg1})` |
| GetContainerOpenSound | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetContainerOpenSound | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetContainerCloseSound | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetContainerCloseSound | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetPlayerRegions | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| fAtan | stub | FO4 equivalent not translated yet (fo4: Math.ATan(x)) |
| GetPerkLevel | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| GetZoneFlag | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetZoneFlag | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| fAsin | stub | FO4 equivalent not translated yet (fo4: Math.ASin(x)) |
| fAcos | stub | FO4 equivalent not translated yet (fo4: Math.ACos(x)) |
| SetNthLevItem | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| SetNthLevItemLevel | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| SetNthLevItemCount | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetBaseFactionRank | stub | FO4 equivalent not translated yet (fo4: Fusion:NVSE.GetBaseFactions / GetBaseRanks (find the faction's index)) |
| SetBaseFactionRank | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetImpactDataSet | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetImpactDataSet | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| HasActionRef | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetHotkey | stub | FO4 equivalent not translated yet (fo4: Actor.MarkItemAsFavorite(akItem, aiSlot)) |
| GetChallengeFlags | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| SetChallengeFlags | stub | not applicable in Fallout 4: FNV challenge records (CHAL) do not exist; Fusion:Geck emulates scripted challenge counters by name |
| LNIsPlayable | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| LNSetIsPlayable | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetZone | stub | FO4 equivalent not translated yet (fo4: ObjectReference.GetEncounterZone()) |
| GetBaseKarma | stub | not applicable in Fallout 4: FNV karma; Fallout 4 has none |
| SetBaseKarma | mapped | `Fusion:JIP.SetBaseKarma({arg0}, {arg1} as ActorBase)` |
| ActorHasEffect | mapped | `({self} as Actor).HasMagicEffect({arg0} as MagicEffect)` |
| GetEquippedData | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetEquippedData | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| EquipItemData | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| Console | mapped | `Fusion:Geck.Run(None, {arg0})` |
| GetDefaultMessageTime | stub | not applicable in Fallout 4: FO4 notifications have a fixed display time |
| SetDefaultMessageTime | stub | not applicable in Fallout 4: FO4 notifications have a fixed display time |
| GetWeaponKillImpulse | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| SetWeaponKillImpulse | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| GetWeaponImpulseDistance | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| SetWeaponImpulseDistance | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| GetWeaponVATSEffect | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| SetWeaponVATSEffect | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| GetWeaponCritFlags | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| SetWeaponCritFlags | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| GetBodyPartData | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetRadius | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetRadius | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| CrosshairRefInList | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetGameSettings | stub | library pending: needs a data-handler query (FNV form type codes differ from FO4's) |
| GetShowQuestItems | stub | not applicable in Fallout 4: FNV inventory setting |
| GetWaterTrait | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetWaterTrait | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetPersistent | stub | not applicable in Fallout 4: persistence is decided at load from the plugin in Fallout 4 |
| GetActorTemplate | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetLeveledActorBase | stub | FO4 equivalent not translated yet (fo4: Actor.GetLeveledActorBase()) |
| GetCreatureDamage | stub | not applicable in Fallout 4: FNV creature attack damage; FO4 creatures are NPCs with weapons |
| SetCreatureDamage | stub | not applicable in Fallout 4: FNV creature attack damage; FO4 creatures are NPCs with weapons |
| GetIsPoisoned | stub | not applicable in Fallout 4: FNV weapon poisons; Fallout 4 has none |
| AddItemAlt | mapped | `{self}.AddItem({arg0}, 1, true)` |
| GetValueAlt | stub | FO4 equivalent not translated yet (fo4: Form.GetGoldValue() / Fusion:Items.GetInstanceValue(owner)) |
| IsComponentLoaded | mapped | `Fusion:JIP.IsComponentLoaded({arg0})` |
| InjectUIXML | mapped | `Fusion:JIP.InjectUIXML({arg0}, {arg1})` |
| InjectUIComponent | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetAmmoTraitNumeric | stub | library pending: needs the Fallout 4 AMMO record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetAmmoTraitNumeric | stub | library pending: needs the Fallout 4 AMMO record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetAmmoProjectile | stub | library pending: needs the Fallout 4 AMMO record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetAmmoProjectile | stub | library pending: needs the Fallout 4 AMMO record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetNumAmmoEffects | stub | not applicable in Fallout 4: FNV ammo effects (AMEF) do not exist; FO4 ammo behaviour comes from OMODs and the projectile |
| GetNthAmmoEffect | stub | not applicable in Fallout 4: FNV ammo effects (AMEF) do not exist; FO4 ammo behaviour comes from OMODs and the projectile |
| AddAmmoEffect | stub | not applicable in Fallout 4: FNV ammo effects (AMEF) do not exist; FO4 ammo behaviour comes from OMODs and the projectile |
| RemoveAmmoEffect | stub | not applicable in Fallout 4: FNV ammo effects (AMEF) do not exist; FO4 ammo behaviour comes from OMODs and the projectile |
| GetAmmoEffectTraitNumeric | stub | not applicable in Fallout 4: FNV ammo effects (AMEF) do not exist; FO4 ammo behaviour comes from OMODs and the projectile |
| SetAmmoEffectTraitNumeric | stub | not applicable in Fallout 4: FNV ammo effects (AMEF) do not exist; FO4 ammo behaviour comes from OMODs and the projectile |
| GetProjectileTraitNumeric | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| SetProjectileTraitNumeric | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| GetProjectileFlag | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| SetProjectileFlag | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| GetProjectileExplosion | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| SetProjectileExplosion | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| GetExplosionTraitNumeric | stub | library pending: needs the Fallout 4 EXPL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetExplosionTraitNumeric | stub | library pending: needs the Fallout 4 EXPL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetExplosionTraitForm | stub | library pending: needs the Fallout 4 EXPL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetExplosionTraitForm | stub | library pending: needs the Fallout 4 EXPL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetExplosionFlag | mapped | `Fusion:JIP.GetExplosionFlag({arg0}, {arg1})` |
| SetExplosionFlag | mapped | `Fusion:JIP.SetExplosionFlag({arg0}, {arg1}, {arg2})` |
| AddScriptVariable | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| GetDelayElapsed | stub | not applicable in Fallout 4: FNV quest script delay timer; Papyrus uses StartTimer |
| SetDelayElapsed | mapped | `Fusion:JIP.SetDelayElapsed({arg0}, {arg1})` |
| GetPackageFlag | stub | library pending: needs the Fallout 4 PACK record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetPackageFlag | mapped | `Fusion:JIP.SetPackageFlag({arg0}, {arg1}, {arg2})` |
| GetGlobalVariable | stub | FO4 equivalent not translated yet (fo4: GlobalVariable.GetValue()) |
| SetGlobalVariable | mapped | `({arg0} as GlobalVariable).SetValue({arg1})` |
| GetFactionReputationType | stub | not applicable in Fallout 4: FNV reputation (REPU) types do not exist in Fallout 4 |
| SetFactionReputationType | stub | not applicable in Fallout 4: FNV reputation (REPU) types do not exist in Fallout 4 |
| RefToString | mapped | `Fusion:JIP.RefToString({arg0}, {arg1})` |
| StringToRef | mapped | `Fusion:JIP.StringToRef({arg0})` |
| GetObjectDimensions | stub | FO4 equivalent not translated yet (fo4: ObjectReference.GetWidth() / GetLength() / GetHeight()) |
| GetIsItem | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetMinOf | mapped | `Fusion:JIP.GetMinOf({arg0}, {arg1}, {arg2}, {arg3}, {arg4})` |
| GetMaxOf | mapped | `Fusion:JIP.GetMaxOf({arg0}, {arg1}, {arg2}, {arg3}, {arg4})` |
| GetCombatStyleTraitNumeric | stub | library pending: needs the Fallout 4 CSTY record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (FO4's combat style fields differ) |
| SetCombatStyleTraitNumeric | stub | library pending: needs the Fallout 4 CSTY record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (FO4's combat style fields differ) |
| GetCombatStyleFlag | stub | library pending: needs the Fallout 4 CSTY record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (FO4's combat style fields differ) |
| SetCombatStyleFlag | stub | library pending: needs the Fallout 4 CSTY record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (FO4's combat style fields differ) |
| GetEnableChildren | mapped | `Fusion:JIP.GetEnableChildren({self})` |
| GetLinkedChildren | mapped | `Fusion:JIP.GetLinkedChildren({self})` |
| GetFollowers | stub | FO4 equivalent not translated yet (fo4: Game.GetPlayerFollowers() (the player's followers, Actor[])) |
| GetCursorPos | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetUIString | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| ReadArrayFromFile | stub | library pending: JIP's CSV array file format |
| ReadStringFromFile | mapped | `Fusion:JIP.ReadStringFromFile({arg0}, {arg1}, {arg2})` |
| WriteArrayToFile | stub | library pending: JIP's CSV array file format |
| WriteStringToFile | mapped | `Fusion:JIP.WriteStringToFile({arg0}, {arg1}, {arg2})` |
| GetClassTraitNumeric | stub | not applicable in Fallout 4: FO4 classes (CLAS) carry no FNV trait/flag data |
| SetClassTraitNumeric | stub | not applicable in Fallout 4: FO4 classes (CLAS) carry no FNV trait/flag data |
| GetClassFlag | stub | not applicable in Fallout 4: FO4 classes (CLAS) carry no FNV trait/flag data |
| SetClassFlag | stub | not applicable in Fallout 4: FO4 classes (CLAS) carry no FNV trait/flag data |
| GetLightTraitNumeric | stub | library pending: needs the Fallout 4 LIGH record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetLightTraitNumeric | mapped | `Fusion:JIP.SetLightTraitNumeric({arg0} as Light, {arg1}, {arg2})` |
| GetLightFlag | stub | library pending: needs the Fallout 4 LIGH record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetLightFlag | stub | library pending: needs the Fallout 4 LIGH record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetSoundTraitNumeric | mapped | `Fusion:JIP.GetSoundTraitNumeric({arg0} as Sound, {arg1})` |
| SetSoundTraitNumeric | mapped | `Fusion:JIP.SetSoundTraitNumeric({arg0} as Sound, {arg1}, {arg2})` |
| GetSoundFlag | stub | library pending: needs the Fallout 4 SOUN record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / BSSoundHandle access |
| SetSoundFlag | mapped | `Fusion:JIP.SetSoundFlag({arg0} as Sound, {arg1}, {arg2})` |
| GetWeaponDetectionSoundLevel | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| SetWeaponDetectionSoundLevel | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| IsEquippedWeaponSilenced | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| IsEquippedWeaponScoped | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| GetWeaponSound | mapped | `Fusion:JIP.GetWeaponSound({arg0} as Weapon, {arg1})` |
| SetWeaponSound | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| SetWeaponItemMod | stub | not applicable in Fallout 4: FNV's three weapon-mod slots; FO4 uses OMODs (Fusion:Weapons.AttachModToEquippedWeapon) |
| SetWeaponItemModEffect | stub | not applicable in Fallout 4: FNV's three weapon-mod slots; FO4 uses OMODs |
| SetWeaponItemModValue | stub | not applicable in Fallout 4: FNV's three weapon-mod slots; FO4 uses OMODs |
| GetWeatherImageSpaceMod | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWeatherImageSpaceMod | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWeatherTexture | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWeatherTexture | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWeatherPrecipitationModel | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWeatherPrecipitationModel | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWeatherTraitNumeric | mapped | `Fusion:JIP.GetWeatherTraitNumeric({arg0} as Weather, {arg1})` |
| SetWeatherTraitNumeric | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWeatherRGBColor | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWeatherRGBColor | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetLandTextureTextureSet | stub | library pending: needs the Fallout 4 LTEX record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetLandTextureTextureSet | stub | library pending: needs the Fallout 4 LTEX record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetLandTextureTraitNumeric | stub | library pending: needs the Fallout 4 LTEX record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetLandTextureTraitNumeric | stub | library pending: needs the Fallout 4 LTEX record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetLandTextureNumGrasses | stub | library pending: needs the Fallout 4 LTEX record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetLandTextureNthGrass | stub | library pending: needs the Fallout 4 LTEX record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| LandTextureAddGrass | stub | library pending: needs the Fallout 4 LTEX record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| LandTextureRemoveGrass | stub | library pending: needs the Fallout 4 LTEX record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetTextureSetTexture | stub | FO4 equivalent not translated yet (fo4: F4SE TextureSet.GetNthTexturePath(n)) |
| SetTextureSetTexture | stub | FO4 equivalent not translated yet (fo4: F4SE TextureSet.SetNthTexturePath(n, path)) |
| GetTextureSetTraitNumeric | stub | library pending: needs the Fallout 4 TXST record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetTextureSetTraitNumeric | stub | library pending: needs the Fallout 4 TXST record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetTextureSetFlag | stub | library pending: needs the Fallout 4 TXST record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetTextureSetFlag | stub | library pending: needs the Fallout 4 TXST record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetClimateSunTexture | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetClimateSunTexture | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetClimateSunGlareTexture | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetClimateSunGlareTexture | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetClimateNightSkyModel | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetClimateNightSkyModel | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetClimateTraitNumeric | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetClimateTraitNumeric | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetClimateNumWeatherTypes | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetClimateNthWeatherType | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetClimateNthWeatherChance | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetClimateNthWeatherGlobal | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| ClimateAddWeatherType | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| ClimateRemoveWeatherType | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetPrimitiveBound | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetPrimitiveBound | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetNumEffects | mapped | `Fusion:JIP.GetNumEffects({arg0})` |
| GetNthEffectBase | mapped | `Fusion:JIP.GetNthEffectBase({arg0}, {arg1})` |
| GetNthEffectTraitNumeric | mapped | `Fusion:JIP.GetNthEffectTraitNumeric({arg0}, {arg1}, {arg2})` |
| SetNthEffectTraitNumeric | mapped | `Fusion:JIP.SetNthEffectTraitNumeric({arg0}, {arg1}, {arg2}, {arg3})` |
| GetNumActorEffects | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetNthActorEffect | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetActiveMenuMode | stub | FO4 equivalent not translated yet (fo4: F4SE UI.IsMenuOpen(asMenu) / Utility.IsInMenuMode()) |
| GetActiveUIComponentName | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetActiveUIComponentFullName | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetActiveUIComponentID | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetMenuTargetRef | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetMenuItemFilter | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| ClickMenuButton | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| RemoveItemTarget | mapped | `{self}.RemoveItem({arg0}, 1, false, {arg1})` |
| GetActorLevelingData | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetActorLevelingData | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetNthEffectBase | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| HasVariableAdded | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| RemoveScriptVariable | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| GetLoadOrderChanged | stub | not applicable in Fallout 4: FNV save mod-index table |
| ValidateModIndex | stub | not applicable in Fallout 4: FNV load-order indices; FO4 compile indices differ |
| RemoveAllAddedVariables | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| AuxiliaryVariableGetSize | mapped | `Fusion:JIP.AuxiliaryVariableGetSize({arg0}, {arg1})` |
| AuxiliaryVariableGetType | mapped | `Fusion:JIP.AuxiliaryVariableGetType({arg0}, {arg1}, {arg2})` |
| AuxiliaryVariableGetFloat | mapped | `Fusion:JIP.AuxiliaryVariableGetFloat({arg0}, {arg1}, {arg2})` |
| AuxiliaryVariableSetFloat | mapped | `Fusion:JIP.AuxiliaryVariableSetFloat({arg0}, {arg1}, {arg2}, {arg3})` |
| AuxiliaryVariableGetRef | mapped | `Fusion:JIP.AuxiliaryVariableGetRef({arg0}, {arg1}, {arg2})` |
| AuxiliaryVariableSetRef | mapped | `Fusion:JIP.AuxiliaryVariableSetRef({arg0}, {arg1}, {arg2}, {arg3})` |
| AuxiliaryVariableGetString | mapped | `Fusion:JIP.AuxiliaryVariableGetString({arg0}, {arg1}, {arg2})` |
| AuxiliaryVariableSetString | mapped | `Fusion:JIP.AuxiliaryVariableSetString({arg0}, {arg1}, {arg2}, {arg3})` |
| AuxiliaryVariableGetAll | mapped | `Fusion:JIP.AuxiliaryVariableGetAll({arg0}, {arg1})` |
| AuxiliaryVariableErase | mapped | `Fusion:JIP.AuxiliaryVariableErase({arg0}, {arg1}, {arg2})` |
| AuxiliaryVariableEraseAll | mapped | `Fusion:JIP.AuxiliaryVariableEraseAll({arg0}, {arg1})` |
| RefMapArrayGetSize | mapped | `Fusion:JIP.RefMapArrayGetSize({arg0})` |
| RefMapArrayGetType | mapped | `Fusion:JIP.RefMapArrayGetType({arg0}, {arg1})` |
| RefMapArrayGetFirst | mapped | `Fusion:JIP.RefMapArrayGetFirst({arg0})` |
| RefMapArrayGetNext | mapped | `Fusion:JIP.RefMapArrayGetNext({arg0})` |
| RefMapArrayGetKeys | mapped | `Fusion:JIP.RefMapArrayGetKeys({arg0})` |
| RefMapArrayGetAll | mapped | `Fusion:JIP.RefMapArrayGetAll({arg0})` |
| RefMapArrayErase | mapped | `Fusion:JIP.RefMapArrayErase({arg0}, {arg1})` |
| RefMapArrayDestroy | mapped | `Fusion:JIP.RefMapArrayDestroy({arg0})` |
| RefMapArrayGetFloat | mapped | `Fusion:JIP.RefMapArrayGetFloat({arg0}, {arg1})` |
| RefMapArraySetFloat | mapped | `Fusion:JIP.RefMapArraySetFloat({arg0}, {arg1}, {arg2})` |
| RefMapArrayGetRef | mapped | `Fusion:JIP.RefMapArrayGetRef({arg0}, {arg1})` |
| RefMapArraySetRef | mapped | `Fusion:JIP.RefMapArraySetRef({arg0}, {arg1}, {arg2})` |
| RefMapArrayGetString | mapped | `Fusion:JIP.RefMapArrayGetString({arg0}, {arg1})` |
| RefMapArraySetString | mapped | `Fusion:JIP.RefMapArraySetString({arg0}, {arg1}, {arg2})` |
| ClearJIPSavedData | stub | FO4 equivalent not translated yet (fo4: Fusion:Store.ClearMod("JIP:Aux") / ClearMod("JIP:RefMap") (abSession for temporary data)) |
| SetValueAlt | mapped | `{arg0}.SetGoldValue({arg1})` |
| GetBodyPartDataSkeleton | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetBodyPartDataSkeleton | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetBodyPartDataRagdoll | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetBodyPartDataRagdoll | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetBodyPartDataHasPart | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetBodyPartTraitNumeric | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetBodyPartTraitNumeric | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetBodyPartTraitForm | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetBodyPartTraitForm | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetBodyPartName | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetBodyPartName | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetBodyPartReplacementModel | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetBodyPartReplacementModel | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetBodyPartFlag | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetBodyPartFlag | stub | library pending: needs the Fallout 4 BPTD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWeaponModReloadAnim | stub | not applicable in Fallout 4: FNV mod reload animation |
| SetWeaponModReloadAnim | stub | not applicable in Fallout 4: FNV mod reload animation |
| AuxiliaryVariableGetAsArray | mapped | `Fusion:JIP.AuxiliaryVariableGetAsArray({arg0}, {arg1})` |
| AuxiliaryVariableSetFromArray | mapped | `Fusion:JIP.AuxiliaryVariableSetFromArray({arg0}, {arg1}, {arg2})` |
| GetSoundSourceFile | mapped | `Fusion:JIP.GetSoundSourceFile({arg0} as Sound)` |
| SetSoundSourceFile | mapped | `Fusion:JIP.SetSoundSourceFile({arg0} as Sound, {arg1})` |
| GetDestructionDataHealth | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetDestructionDataHealth | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetDestructionDataTargetable | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetDestructionDataTargetable | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetDestructionDataNumStages | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetNthDestructionStageTrait | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetNthDestructionStageTrait | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetNthDestructionStageExplosion | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetNthDestructionStageExplosion | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetNthDestructionStageDebris | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetNthDestructionStageDebris | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetNthDestructionStageReplacement | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetNthDestructionStageReplacement | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetTeammates | mapped | `Fusion:JIP.GetTeammates()` |
| GetCurrentWeather | mapped | `Weather.GetCurrentWeather()` |
| GetCurrentClimate | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetCurrentClimate | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| RefreshCurrentClimate | mapped | `Fusion:JIP.RefreshCurrentClimate()` |
| GetWorldspaceClimate | stub | library pending: needs the Fallout 4 WRLD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWorldspaceClimate | mapped | `Fusion:JIP.SetWorldspaceClimate({arg0} as WorldSpace, {arg1})` |
| GetActorVoiceType | mapped | `{self}.GetVoiceType()` |
| SetActorVoiceType | mapped | `({self} as Actor).SetOverrideVoiceType({arg0} as VoiceType)` |
| GetCreatureReach | stub | not applicable in Fallout 4: FNV creature data |
| GetIsImmobile | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| PickFromList | stub | FO4 equivalent not translated yet (fo4: Fusion:NVSE.PickOneOf(akContainer, akList)) |
| SetStageAlt | stub | FO4 equivalent not translated yet (fo4: Quest.SetStage(aiStage)) |
| ToggleNoZPosReset | stub | not applicable in Fallout 4: JIP engine toggle |
| GetProjectileRefSource | mapped | `Fusion:JIP.GetProjectileRefSource({self})` |
| SetProjectileRefSource | mapped | `Fusion:JIP.SetProjectileRefSource({self}, {arg0})` |
| GetProjectileRefWeapon | mapped | `Fusion:JIP.GetProjectileRefWeapon({self})` |
| SetProjectileRefWeapon | mapped | `Fusion:JIP.SetProjectileRefWeapon({self}, {arg0})` |
| GetProjectileRefLifeTime | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| GetProjectileRefDistanceTraveled | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| GetProjectileRefDamage | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| SetProjectileRefDamage | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| GetProjectileRefSpeedMult | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| SetProjectileRefSpeedMult | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| GetWorldspaceFlag | stub | library pending: needs the Fallout 4 WRLD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWorldspaceFlag | stub | library pending: needs the Fallout 4 WRLD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetIdleLoopTimes | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| ToggleCreatureModel | mapped | `Fusion:JIP.ToggleCreatureModel({arg0}, {arg1}, {arg2} as ActorBase)` |
| CreatureHasModel | mapped | `Fusion:JIP.CreatureHasModel({arg0}, {arg1} as ActorBase)` |
| GetCreatureModels | stub | not applicable in Fallout 4: FNV creature model list |
| DisableNavMeshAlt | mapped | `Fusion:JIP.DisableNavMeshAlt({arg0})` |
| EnableNavMeshAlt | mapped | `Fusion:JIP.EnableNavMeshAlt({arg0})` |
| GetTerrainHeight | mapped | `Fusion:JIP.GetTerrainHeight({arg0}, {arg1})` |
| RefMapArrayValidate | mapped | `Fusion:JIP.RefMapArrayValidate({arg0})` |
| HasPrimitive | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| AddPrimitive | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| AddDestructionStage | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| RemoveDestructionStage | stub | library pending: needs the Fallout 4 destruction data (BGSDestructibleObjectData) record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWeaponShellCasingModel | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| SetWeaponShellCasingModel | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| AddNewEffect | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| RemoveNthEffect | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| SetObjectEffect | mapped | `Fusion:JIP.SetObjectEffect({arg0}, {arg1})` |
| GetActorUnarmedEffect | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| SetActorUnarmedEffect | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| IsPCInCombat | stub | FO4 equivalent not translated yet (fo4: Game.GetPlayer().IsInCombat()) |
| CCCOnLoad | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCSetFloat | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCSetString | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCSetTrait | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCGetDistance | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCTaskPackageFlags | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCSetEquipped | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCInFaction | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCSetNCCS | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| GetEncumbranceRate | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCLoadNCCS | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCSavedForm | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCLocationName | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCGetReputation | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| GetSelectedItemRef | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetWeaponRefModFlags | stub | FO4 equivalent not translated yet (fo4: Fusion:Items.GetInstanceMods(owner)) |
| SetWeaponRefModFlags | stub | FO4 equivalent not translated yet (fo4: Fusion:Items.AttachModToInstance / RemoveModFromInstance) |
| GetBarterItems | stub | library pending: needs the barter menu's item lists |
| GetItemRefCurrentHealth | stub | FO4 equivalent not translated yet (fo4: Fusion:Items.GetInstanceHealth(owner)) |
| SetItemRefCurrentHealth | stub | FO4 equivalent not translated yet (fo4: Fusion:Items.SetInstanceHealth(owner, value)) |
| GetBarterGoldAlt | stub | library pending: needs the barter menu's item lists |
| GetRecipeMenuSelection | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetRecipeMenuCategory | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| UnlockRecipeMenuQuantity | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetRecipeMenuNumSubcategories | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| SetHotkeyItemRef | stub | not applicable in Fallout 4: FNV hotkey slots; FO4 favourites are a different system (Actor.MarkItemAsFavorite) |
| EquipItemAlt | mapped | `({self} as Actor).EquipItem({arg0}, false, false)` |
| UnequipItemAlt | mapped | `({self} as Actor).UnequipItem({arg0}, false, false)` |
| DropAlt | mapped | `{self}.DropObject({arg0}, 1)` |
| DropMeAlt | stub | FO4 equivalent not translated yet (fo4: ObjectReference.Drop()) |
| GetFormDescription | mapped | `Fusion:JIP.GetFormDescription({arg0})` |
| GetAddictionEffect | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| SetAddictionEffect | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetAddictionChance | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| SetAddictionChance | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetIsPoison | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetContainerRespawns | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetContainerRespawns | mapped | `Fusion:JIP.SetContainerRespawns({arg0}, {arg1})` |
| ModBaseActorValue | stub | FO4 equivalent not translated yet (fo4: ObjectReference.SetValue(av, GetBaseValue(av) + delta)) |
| GetGrassTraitNumeric | stub | library pending: needs the Fallout 4 GRAS record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetGrassTraitNumeric | mapped | `Fusion:JIP.SetGrassTraitNumeric({arg0}, {arg1}, {arg2})` |
| GetGrassModel | stub | library pending: needs the Fallout 4 GRAS record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetGrassModel | stub | library pending: needs the Fallout 4 GRAS record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWheelDisabled | stub | not applicable in Fallout 4: FNV companion wheel |
| SetWheelDisabled | stub | not applicable in Fallout 4: FNV companion wheel |
| GetInterruptPackage | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| EnableImprovedRecipeMenu | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| InitItemFilter | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| SetItemFilter | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetSessionTime | stub | FO4 equivalent not translated yet (fo4: Utility.GetCurrentRealTime()) |
| GetQuestTargetsChanged | stub | not applicable in Fallout 4: FNV quest-target refresh flag |
| GetWorldMapPosMults | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetActiveEffects | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetActorProcessingLevel | mapped | `Fusion:JIP.GetActorProcessingLevel({self} as Actor)` |
| GetActorsByProcessingLevel | mapped | `Fusion:JIP.GetActorsByProcessingLevel({arg0})` |
| GetExteriorCell | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetCellBuffered | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| MessageExAlt | mapped | `Fusion:JIP.MessageExAlt({arg0}, {arg1})` |
| GetTempEffects | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| RemoveNthTempEffect | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetActorLightAmount | stub | FO4 equivalent not translated yet (fo4: Actor.GetLightLevel()) |
| GetActorAlpha | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetActorDiveBreath | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetActorDiveBreath | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetGameDifficulty | mapped | `Game.GetDifficulty()` |
| ToggleFirstPerson | mapped | `statement block` |
| StopIdle | stub | not in the library spec |
| GetCombatTargets | stub | FO4 equivalent not translated yet (fo4: Actor.GetAllCombatTargets() (Actor[])) |
| GetCombatAllies | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetDetectedActors | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetDetectingActors | mapped | `Fusion:JIP.GetDetectingActors({self} as Actor)` |
| ClearActiveQuest | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| SetFormDescription | mapped | `Fusion:JIP.SetFormDescription({arg0}, {arg1})` |
| GetPCFastTravelled | mapped | `Fusion:JIP.GetPCFastTravelled({self})` |
| GetPCMovedCell | mapped | `Fusion:JIP.GetPCMovedCell()` |
| GetPCDetectionState | mapped | `Fusion:JIP.GetPCDetectionState()` |
| GetFontFile | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| SetFontFile | mapped | `Fusion:JIP.SetFontFile({arg0}, {arg1})` |
| ShowTextInputMenu | stub | not in the library spec |
| GetPipboyRadio | stub | FO4 equivalent not translated yet (fo4: Game.IsPlayerRadioOn() / Game.GetPlayerRadioFrequency()) |
| CCCSayTo | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| CCCRunResultScripts | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| GetCombatDisabled | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetCombatDisabled | mapped | `Fusion:JIP.SetCombatDisabled({self} as Actor, {arg0}, {arg1} as Actor)` |
| ToggleNoHealthReset | stub | not applicable in Fallout 4: JIP engine toggle for FNV's health reset |
| GetCurrentStablePackage | stub | FO4 equivalent not translated yet (fo4: Actor.GetCurrentPackage()) |
| MoveToCell | mapped | `Fusion:JIP.MoveToCell({self}, {arg0}, {arg1}, {arg2}, {arg3})` |
| MoveToEditorPosition | mapped | `{self}.MoveToMyEditorLocation()` |
| GetTeammateUsingAmmo | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetTeammateUsingAmmo | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| ToggleDetectionFix | stub | not applicable in Fallout 4: JIP engine fix for FNV detection |
| ToggleIgnoreLockedDoors | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| CCCSetFollowState | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| IsInCombatWith | mapped | `Fusion:Geck.IsCombatTarget({self} as Actor, {arg0} as Actor)` |
| RefToPosStr | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| MoveToPosStr | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| RefMapArrayGetValue | mapped | `Fusion:JIP.RefMapArrayGetValue({arg0}, {arg1})` |
| RefMapArraySetValue | mapped | `Fusion:JIP.RefMapArraySetValue({arg0}, {arg1}, {arg2})` |
| GetAllItems | stub | FO4 equivalent not translated yet (fo4: F4SE ObjectReference.GetInventoryItems()) |
| GetAllItemRefs | stub | library pending: needs an FO4 inventory (BGSInventoryList) accessor |
| LockEquipment | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| IsAttacking | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetPCUsingScope | mapped | `Fusion:Actors.IsSighted(Game.GetPlayer())` |
| HolsterWeapon | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetFallTimeElapsed | mapped | `Fusion:JIP.GetFallTimeElapsed({self} as Actor)` |
| GetFallTimeRemaining | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| ResetFallTime | mapped | `Fusion:JIP.ResetFallTime({self} as Actor)` |
| GetCenterPos | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetIdleLoopTimes | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| CCCSMS | stub | not applicable in Fallout 4: Companion Core Compatibility helpers for FNV companion scripts; FO4 companions use the vanilla follower system |
| GetDetonationTimer | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| SetDetonationTimer | mapped | `Fusion:JIP.SetDetonationTimer({self}, {arg0})` |
| GetMineArmed | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| GetRefType | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetEffectFlag | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| SetEffectFlag | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetBaseEffectFlag | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| SetBaseEffectFlag | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetPCUsingIronSights | mapped | `Game.GetPlayer().IsInIronSights()` |
| GetPCLastExteriorDoor | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetRadiationLevelAlt | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| IsInWater | mapped | `Fusion:JIP.IsInWater({self} as Actor)` |
| SetEmbeddedWeaponNode | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| SetEmbeddedWeaponAV | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| GetDroppedRefs | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| MoveAwayFromPlayer | stub | not applicable in Fallout 4: JIP AI helper for FNV packages |
| FaceObject | mapped | `Fusion:JIP.FaceObject({self} as Actor, {arg0})` |
| Turn | mapped | `Fusion:JIP.Turn({self} as Actor, {arg0})` |
| SetMessageDisabled | stub | library pending: needs a message hook |
| GetMessageDisabled | stub | library pending: needs a message hook |
| GetAshPileSource | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetMessageFlags | stub | library pending: needs the Fallout 4 MESG record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetMessageFlags | stub | library pending: needs the Fallout 4 MESG record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| ToggleObjectCollision | mapped | `Fusion:JIP.ToggleObjectCollision({self}, {arg0})` |
| IsSoundPlaying | mapped | `Fusion:JIP.IsSoundPlaying({arg0} as Sound, {arg1})` |
| SwapTextureEx | mapped | `Fusion:Geck.SwapTextureOnRef({arg0}, {arg1}, {arg2})` |
| GetMaterialPropertyValue | mapped | `Fusion:JIP.GetMaterialPropertyValue({self}, {arg0}, {arg1})` |
| SetMaterialPropertyValue | mapped | `Fusion:JIP.SetMaterialPropertyValue({self}, {arg0}, {arg1}, {arg2})` |
| GetSoundPlayers | stub | library pending: needs the Fallout 4 SOUN record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / BSSoundHandle access |
| SetMessageDisplayTime | stub | library pending: needs the Fallout 4 MESG record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetImpactDataModel | stub | library pending: needs the Fallout 4 IPCT/IPDS record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetImpactDataModel | stub | library pending: needs the Fallout 4 IPCT/IPDS record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetImpactDataTrait | stub | library pending: needs the Fallout 4 IPCT/IPDS record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetImpactDataTraitNumeric | stub | library pending: needs the Fallout 4 IPCT/IPDS record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetImpactDataTraitForm | stub | library pending: needs the Fallout 4 IPCT/IPDS record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| sv_RegexMatch | mapped | `Fusion:JIP.sv_RegexMatch({arg0}, {arg1})` |
| sv_RegexSearch | mapped | `Fusion:JIP.sv_RegexSearch({arg0}, {arg1})` |
| sv_RegexReplace | mapped | `Fusion:JIP.sv_RegexReplace({arg0}, {arg1})` |
| SetOnMenuClickEventHandler | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| SetOnFastTravelEventHandler | stub | not in the library spec |
| SetOnMenuOpenEventHandler | stub | not in the library spec |
| SetOnMenuCloseEventHandler | stub | not in the library spec |
| SetOnAnimActionEventHandler | stub | not in the library spec |
| SetOnPlayGroupEventHandler | stub | not in the library spec |
| SetOnHealthDamageEventHandler | stub | library pending: needs a hit-data hook: FO4's OnHit does not report damage amounts |
| SetOnCrippledLimbEventHandler | stub | not in the library spec |
| SetOnFireWeaponEventHandler | stub | converter lowering: converter: event handler UDF lowered to RegisterForAnimationEvent(actor, "weaponFire") + OnAnimationEvent |
| GetCurrentAmmo | stub | FO4 equivalent not translated yet (fo4: Fusion:Weapons.GetEquippedAmmo(akActor)) |
| GetCurrentAmmoRounds | mapped | `Fusion:Weapons.GetAmmoInClip({self} as Actor)` |
| GetMoonTexture | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetMoonTexture | mapped | `Fusion:JIP.SetMoonTexture({arg0}, {arg1})` |
| SetFullNameAlt | mapped | `{arg1}.SetName({arg0})` |
| SetWeatherTransitionTimeOverride | mapped | `Fusion:JIP.SetWeatherTransitionTimeOverride({arg0})` |
| GetDetectionValue | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetBaseActorValueAlt | stub | FO4 equivalent not translated yet (fo4: ObjectReference.GetBaseValue(av)) |
| SetOnMouseoverChangeEventHandler | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetAlwaysRun | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetAutoMove | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetSpeedMult | mapped | `({self} as Actor).SetValue(Game.GetForm(0x000002DA) as ActorValue, 100)` |
| GetIsRagdolled | mapped | `Fusion:JIP.GetIsRagdolled({self} as Actor)` |
| ForceActorDetectionValue | mapped | `Fusion:JIP.ForceActorDetectionValue({self} as Actor, {arg0}, {arg1})` |
| SetOnPCTargetChangeEventHandler | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| FreePlayer | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| AuxVarGetFltCond | stub | not applicable in Fallout 4: condition-only function; FO4 conditions cannot call plugin functions |
| GetLocalGravity | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetLocalGravityVector | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetActorVelocity | mapped | `Fusion:JIP.GetActorVelocity({self} as Actor, \` |
| IsInAir | mapped | `Fusion:FO76.IsInAir({self} as Actor)` |
| GetHasContact | mapped | `Fusion:JIP.GetHasContact({self}, {arg0})` |
| GetContactRefs | mapped | `Fusion:JIP.GetContactRefs({self})` |
| GetHasContactBase | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetHasContactType | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetObjectUnderFeet | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetHasPhantom | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetArmorRCT | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.GetArmorRating(owner)) |
| SetArmorRCT | stub | FO4 equivalent not translated yet (fo4: F4SE InstanceData.SetArmorRating(owner, value)) |
| GetPerkFlag | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| SetPerkFlag | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| ModLogPrint | mapped | `Fusion:JIP.ModLogPrint({arg0}, {arg1})` |
| GetBaseEffectScript | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| SetBaseEffectScript | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetWaterNoiseTexture | stub | library pending: needs the Fallout 4 WATR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWaterNoiseTexture | stub | library pending: needs the Fallout 4 WATR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWaterFormEffect | stub | library pending: needs the Fallout 4 WATR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWaterSound | stub | library pending: needs the Fallout 4 WATR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWaterSound | stub | library pending: needs the Fallout 4 WATR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetInteractionDisabled | stub | FO4 equivalent not translated yet (fo4: ObjectReference.IsActivationBlocked()) |
| SetInteractionDisabled | mapped | `{self}.BlockActivation({arg0})` |
| GetInteractionDisabledType | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetInteractionDisabledType | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetImageSpaceTrait | stub | library pending: needs the Fallout 4 IMGS/IMAD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table; FO4 image spaces differ |
| SetImageSpaceTrait | stub | library pending: needs the Fallout 4 IMGS/IMAD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table; FO4 image spaces differ |
| GetImageSpaceModTrait | mapped | `Fusion:JIP.GetImageSpaceModTrait({arg0} as ImageSpaceModifier, {arg1})` |
| SetImageSpaceModTrait | mapped | `Fusion:JIP.SetImageSpaceModTrait({arg0} as ImageSpaceModifier, {arg1}, {arg2})` |
| SetOnKeyDownEventHandler | stub | converter lowering: converter: event handler UDF lowered to F4SE RegisterForKey(code) + OnKeyDown |
| SetOnKeyUpEventHandler | stub | converter lowering: converter: event handler UDF lowered to F4SE RegisterForKey(code) + OnKeyUp |
| SetOnControlDownEventHandler | stub | not in the library spec |
| SetOnControlUpEventHandler | stub | not in the library spec |
| SetGameMainLoopCallback | mapped | `Fusion:JIP.SetGameMainLoopCallback({arg0}, {arg1}, {arg2}, {arg3})` |
| GetGlobalRef | stub | not applicable in Fallout 4: JIP keeps a FormID in a global's float bits; FO4 globals are plain floats (use Fusion:Store.SetForm or a property) |
| SetGlobalRef | stub | not applicable in Fallout 4: JIP keeps a FormID in a global's float bits; FO4 globals are plain floats (use Fusion:Store.SetForm or a property) |
| GetWorldspaceNoiseTexture | stub | library pending: needs the Fallout 4 WRLD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWorldspaceNoiseTexture | stub | library pending: needs the Fallout 4 WRLD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWorldspaceWaterType | stub | library pending: needs the Fallout 4 WRLD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWorldspaceWaterType | stub | library pending: needs the Fallout 4 WRLD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetWorldspaceImagespace | stub | library pending: needs the Fallout 4 WRLD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWorldspaceImagespace | mapped | `Fusion:JIP.SetWorldspaceImagespace({arg0} as WorldSpace, {arg1})` |
| SetCellWaterForm | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetCellClimate | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetCellClimate | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetCellNoiseTexture | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetCellNoiseTexture | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| RemoveMeIRAlt | stub | library pending: needs an FO4 inventory (BGSInventoryList) accessor |
| GetScriptDisabled | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| SetScriptDisabled | stub | not in the library spec |
| GetScriptEventDisabled | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| SetScriptEventDisabled | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| FakeScriptEvent | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| RefreshItemsList | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| AddRefMapMarker | mapped | `Fusion:JIP.AddRefMapMarker({self})` |
| RemoveRefMapMarker | mapped | `Fusion:JIP.RemoveRefMapMarker({self})` |
| RefHasMapMarker | mapped | `Fusion:JIP.RefHasMapMarker({self})` |
| IsSpellTargetAlt | mapped | `Fusion:Geck.IsSpellTarget({self} as Actor, {arg0})` |
| GetCalculatedWeaponDamage | stub | FO4 equivalent not translated yet (fo4: Fusion:Weapons.GetAttackDamage(owner)) |
| GetOptionalPatch | mapped | `Fusion:JIP.GetOptionalPatch({arg0})` |
| SetOptionalPatch | mapped | `Fusion:JIP.SetOptionalPatch({arg0}, {arg1})` |
| SetPosEx | mapped | `{self}.SetPosition({arg0}, {arg1}, {arg2})` |
| GetReticlePos | mapped | `Fusion:JIP.GetReticlePos({arg0}, {arg1})` |
| GetReticleRange | mapped | `Fusion:JIP.GetReticleRange({arg0}, {arg1}, {arg2})` |
| MoveToReticle | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetRefName | mapped | `Fusion:JIP.SetRefName({self}, {arg0})` |
| GetActorValueModifier | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetPerkModifier | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetOnQuestStageEventHandler | stub | converter lowering: converter: event handler UDF lowered to RegisterForRemoteEvent(quest, "OnStageSet") |
| SetAngleEx | mapped | `{self}.SetAngle({arg0}, {arg1}, {arg2})` |
| GetTeleportDoor | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetBarterPriceMult | stub | library pending: needs the barter price multiplier |
| SetBarterPriceMult | stub | library pending: needs the barter price multiplier |
| SetOnDialogTopicEventHandler | stub | not in the library spec |
| TapButton | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| TapTrigger | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| SetOnTriggerDownEventHandler | stub | converter lowering: converter: event handler UDF lowered to RegisterForKey on the trigger's F4SE key code + OnKeyDown |
| SetOnTriggerUpEventHandler | stub | converter lowering: converter: event handler UDF lowered to RegisterForKey on the trigger's F4SE key code + OnKeyUp |
| SetOnCriticalHitEventHandler | stub | not in the library spec |
| GetHitHealthDamage | mapped | `Fusion:JIP.GetHitHealthDamage({self} as Actor)` |
| GetHitLimbDamage | stub | library pending: needs a hit-data hook: FO4's OnHit does not report damage amounts |
| CrippleLimb | stub | FO4 equivalent not translated yet (fo4: ObjectReference.DamageValue(<limb condition actor value>, 100)) |
| HoldControl | stub | FO4 equivalent not translated yet (fo4: Fusion:NVSE.HoldKey(Fusion:NVSE.GetControl(aiControl))) |
| ReleaseControl | stub | FO4 equivalent not translated yet (fo4: Fusion:NVSE.ReleaseKey(Fusion:NVSE.GetControl(aiControl))) |
| PlayIdleEx | mapped | `({self} as Actor).PlayIdle({arg0} as Idle)` |
| SetBipedModelPathAlt | mapped | `Fusion:JIP.SetBipedModelPathAlt({arg0}, {arg1}, {arg2})` |
| GetKillXP | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetKiller | mapped | `({self} as Actor).GetKiller()` |
| KillActorAlt | stub | FO4 equivalent not translated yet (fo4: Actor.Kill(akKiller)) |
| ReloadEquippedModels | mapped | `Fusion:JIP.ReloadEquippedModels({self} as Actor, {arg0})` |
| MoveToFadeDelay | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| RunScriptSnippet | stub | library pending: needs runtime compilation of FNV script text; one console-syntax line can go through Fusion:Geck.Run |
| ScriptWait | stub | converter lowering: converter: Utility.Wait inside the converted function |
| IsScriptWaiting | stub | converter lowering: converter: Utility.Wait inside the converted function |
| StopScriptWaiting | stub | converter lowering: converter: Utility.Wait inside the converted function |
| GetCrosshairWater | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetScriptBlockDisabled | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| SetScriptBlockDisabled | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| GetPlayedIdle | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| IsIdlePlayingEx | mapped | `Fusion:JIP.IsIdlePlayingEx({self} as Actor, {arg0})` |
| GetObjectiveTargets | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| SetObjectiveNthTarget | mapped | `Fusion:JIP.SetObjectiveNthTarget({arg0}, {arg1}, {arg2}, {arg3})` |
| GetObjectiveHasTarget | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| AddObjectiveTarget | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| RemoveObjectiveTarget | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| GetObjectiveText | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| SetObjectiveText | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| GetArmorAudioTemplate | stub | library pending: needs the Fallout 4 ARMO record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetArmorAudioTemplate | mapped | `Fusion:JIP.SetArmorAudioTemplate({arg0}, {arg1})` |
| SetWeaponOut | mapped | `statement block` |
| SetTerminalUIModel | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| AddBaseEffectListEffect | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| RemoveBaseEffectListEffect | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| ShowQuantityMenu | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| MessageBoxExAlt | stub | library pending: the callback UDF receives the clicked button; needs a message box with run-time buttons (FO4 Message forms have fixed buttons) |
| GetVATSTargets | stub | library pending: needs the VATS target list |
| HasScriptBlock | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| CastImmediate | mapped | `({arg0} as Spell).Cast({self}, None)` |
| IsInCharGen | stub | library pending: needs the chargen state (Fusion:Geck records RecordInChargen) |
| DisableScriptedActivate | stub | FO4 equivalent not translated yet (fo4: ObjectReference.BlockActivation(abBlocked)) |
| GetHitAttacker | mapped | `Fusion:JIP.GetHitAttacker({self})` |
| GetHitProjectile | stub | converter lowering: converter: read it from the OnHit event parameters in the converted handler (akProjectile) |
| GetHitWeapon | mapped | `Fusion:JIP.GetHitWeapon({self})` |
| GetGameDaysPassed | mapped | `Utility.GetCurrentGameTime()` |
| GetWaterImmersionPerc | mapped | `Fusion:JIP.GetWaterImmersionPerc({self} as Actor)` |
| GetProjectileMuzzleFlash | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| SetProjectileMuzzleFlash | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| DismemberLimb | mapped | `Fusion:JIP.DismemberLimb({self} as Actor, {arg0}, {arg1})` |
| RunBatchScript | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| IsArmorAddon | stub | FO4 equivalent not translated yet (fo4: (akForm as ArmorAddon) != None) |
| ToggleCraftingMessages | stub | library pending: needs a message hook |
| ToggleHardcoreTracking | mapped | `Fusion:JIP.ToggleHardcoreTracking({arg0})` |
| SetGameDifficulty | mapped | `Fusion:JIP.SetGameDifficulty({arg0})` |
| GetEquippedItemRef | stub | FO4 equivalent not translated yet (fo4: Fusion:Actors.GetEquippedItems(akActor)) |
| ExecuteScript | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| IsFleeing | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetEnemyHealthTarget | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetCurrentAmmoRounds | stub | FO4 equivalent not translated yet (fo4: Fusion:Weapons.SetAmmoInClip(akActor, aiCount)) |
| IsAnimPlayingEx | mapped | `Fusion:JIP.IsAnimPlayingEx({self}, {arg0}, {arg1}, {arg2}, {arg3})` |
| AttachAshPileEx | mapped | `({self} as Actor).AttachAshPile({arg0})` |
| MarkActivatorAshPile | mapped | `Fusion:JIP.MarkActivatorAshPile({arg0})` |
| SetActorVelocity | mapped | `Fusion:JIP.SetActorVelocity({self} as Actor, \` |
| GetRigidBodyMass | stub | FO4 equivalent not translated yet (fo4: ObjectReference.GetMass()) |
| PushObject | mapped | `{self}.ApplyHavokImpulse({arg0}, {arg1}, {arg2}, {arg3})` |
| GetSkeletonModel | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetNPCSkeletonModel | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetCRESkeletonModel | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetBodyPartData | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetTargetUnreachable | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| MoveToContainer | stub | FO4 equivalent not translated yet (fo4: akContainer.AddItem(akRef)) |
| GetNifBlockTranslation | mapped | `Fusion:JIP.GetNifBlockTranslation({self}, {arg0}, {arg1}, {arg2})` |
| SetNifBlockTranslation | mapped | `Fusion:JIP.SetNifBlockTranslation({self}, {arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5})` |
| GetNifBlockRotation | mapped | `Fusion:JIP.GetNifBlockRotation({self}, {arg0}, {arg1}, {arg2})` |
| SetNifBlockRotation | mapped | `Fusion:JIP.SetNifBlockRotation({self}, {arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5})` |
| GetNifBlockScale | mapped | `Fusion:JIP.GetNifBlockScale({self}, {arg0}, {arg1})` |
| SetNifBlockScale | mapped | `Fusion:JIP.SetNifBlockScale({self}, {arg0}, {arg1}, {arg2})` |
| GetNifBlockFlag | mapped | `Fusion:JIP.GetNifBlockFlag({self}, {arg0}, {arg1}, {arg2})` |
| SetNifBlockFlag | mapped | `Fusion:JIP.SetNifBlockFlag({self}, {arg0}, {arg1}, {arg2}, {arg3})` |
| GetBufferedCells | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| SetVATSTargetable | mapped | `Fusion:JIP.SetVATSTargetable({self} as Actor, {arg0})` |
| GetWindDirection | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetWindDirection | mapped | `Fusion:JIP.SetWindDirection({arg0})` |
| GetCreatureWeaponList | stub | not applicable in Fallout 4: FNV creature weapon list |
| SetWindSpeedMult | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| TriggerLightningFX | mapped | `Fusion:JIP.TriggerLightningFX()` |
| GetObjectVelocity | mapped | `Fusion:JIP.GetObjectVelocity({self}, {arg0})` |
| GetAngularVelocity | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetAngularVelocity | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| PlaceAtCell | mapped | `Fusion:JIP.PlaceAtCell({arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5})` |
| GetRayCastPos | stub | returns Float[]: the command writes the results into named script variables |
| GetAnimSequenceFrequency | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetAnimSequenceFrequency | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| StopSound | mapped | `Fusion:JIP.StopSound({arg0} as Sound, {arg1})` |
| IsMusicPlaying | stub | library pending: needs the Fallout 4 SOUN record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / BSSoundHandle access |
| SetMusicState | mapped | `Fusion:JIP.SetMusicState({arg0})` |
| GetNoUnequip | stub | library pending: needs an FO4 inventory (BGSInventoryList) accessor |
| SetNoUnequip | stub | library pending: needs an FO4 inventory (BGSInventoryList) accessor |
| SetCursorPos | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| MoveToNode | mapped | `{self}.MoveToNode({arg0}, {arg1})` |
| GetDeathItem | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetDeathItem | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetActorLeveledList | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetPlayerPerks | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| UnloadUIComponent | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetQuests | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| GetQuestObjectives | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| GetActiveObjectives | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| GetObjectiveTeleportLinks | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| GetNifBlockParentNodes | mapped | `Fusion:JIP.GetNifBlockParentNodes({self}, {arg0}, {arg1})` |
| ClearMessageQueue | stub | library pending: needs the HUD message queue |
| InitMiniMap | stub | not applicable in Fallout 4: JIP's HUD minimap is built from FNV tile UI; FO4 menus are Scaleform |
| UpdateMiniMap | stub | not applicable in Fallout 4: JIP's HUD minimap is built from FNV tile UI; FO4 menus are Scaleform |
| GetCrosshairRefEx | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| IsMobile | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| IsGrabbable | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetOnLocationDiscoverEventHandler | stub | not in the library spec |
| AttachLight | mapped | `Fusion:JIP.AttachLight({self}, {arg0}, {arg1} as Light, {arg2}, {arg3}, {arg4})` |
| RemoveLight | mapped | `Fusion:JIP.RemoveLight({self}, {arg0})` |
| SetOnCraftingEventHandler | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| IsInKillCam | stub | FO4 equivalent not translated yet (fo4: Game.IsVATSPlaybackActive()) |
| SwapObjectLOD | stub | not applicable in Fallout 4: FNV object LOD; FO4 LOD is precombined/BTO |
| ResetClouds | mapped | `Fusion:JIP.ResetClouds()` |
| GetPluginHeaderVersion | stub | library pending: needs the plugin's TES4 header version (TESFile) |
| SetOnHitEventHandler | stub | converter lowering: converter: event handler UDF lowered to RegisterForHitEvent + OnHit |
| SetSystemColor | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetArmourPenetrated | stub | library pending: needs a hit-data hook: FO4's OnHit does not report damage amounts |
| GetImpactMaterialType | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetImpactMaterialType | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetImpactDataSetForm | stub | library pending: needs the Fallout 4 IPCT/IPDS record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetImpactDataSetForm | stub | library pending: needs the Fallout 4 IPCT/IPDS record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| SetQuestFlag | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| GetQuestFlag | stub | library pending: needs FO4 quest objective/flag accessors (FO4 objective targets are aliases) |
| PushActorAwayAlt | mapped | `Fusion:JIP.PushActorAwayAlt({self} as Actor, {arg0}, {arg1}, {arg2}, {arg3}, {arg4})` |
| SetGameHour | mapped | `(Game.GetForm(0x00000038) as GlobalVariable).SetValue({arg0})` |
| GetGameVolume | mapped | `Fusion:JIP.GetGameVolume({arg0})` |
| SetGameVolume | mapped | `Fusion:JIP.SetGameVolume({arg0}, {arg1})` |
| MoveAwayFrom | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetEquippedWeaponPoison | stub | not applicable in Fallout 4: FNV weapon poisons; Fallout 4 has none |
| SuppressQuestMessages | stub | library pending: needs a message hook |
| TravelToRef | mapped | `({self} as Actor).PathToReference({arg0}, 1.0)` |
| GetIsLAA | mapped | `Fusion:JIP.GetIsLAA()` |
| fTan | stub | FO4 equivalent not translated yet (fo4: Math.Tan(degrees)) |
| fAtan2 | mapped | `Fusion:NVSE.dATan2({arg0}, {arg1})` |
| DonnerReedKuruParty | stub | not applicable in Fallout 4: JIP easter-egg command |
| SetArmorClass | stub | not applicable in Fallout 4: FNV armor weight class; FO4 armor has none |
| GetEquippedEx | mapped | `Fusion:JIP.GetEquippedEx({self} as Actor, {arg0} as FormList)` |
| TestEquippedSlots | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetWeaponOnHitSetting | stub | not applicable in Fallout 4: FNV on-hit dismember setting |
| SetWeaponOnHitSetting | stub | not applicable in Fallout 4: FNV on-hit dismember setting |
| GetWeaponSemiAutoFireDelay | stub | FO4 equivalent not translated yet (fo4: Fusion:Weapons.GetAttackDelay(owner)) |
| SetWeaponSemiAutoFireDelay | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| IsStickDisabled | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| SetStickDisabled | stub | library pending: needs gamepad state from BSInputDeviceManager/XInput and an input hook for disable/hold/tap |
| GetActiveIMODs | stub | library pending: needs the Fallout 4 IMGS/IMAD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table; FO4 image spaces differ |
| ToggleItemUnique | mapped | `Fusion:JIP.ToggleItemUnique({arg0}, {arg1})` |
| SetTextInputExtendedProps | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| SetTextInputString | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| ClickMenuTile | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| StringToActorValue | stub | FO4 equivalent not translated yet (fo4: Fusion:JIP.StringToRef(editor ID) as ActorValue) |
| GetFactions | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetBaseItems | mapped | `Fusion:JIP.GetBaseItems({arg0})` |
| GetHit3DData | stub | library pending: needs a hit-data hook: FO4's OnHit does not report damage amounts |
| GetWeaponModel | mapped | `Fusion:JIP.GetWeaponModel({arg0}, {arg1})` |
| SetWeaponModel | stub | not in the library spec |
| GetOwnerOfCell | stub | FO4 equivalent not translated yet (fo4: Cell.GetActorOwner() / Cell.GetFactionOwner()) |
| TogglePipBoyLight | mapped | `Fusion:JIP.TogglePipBoyLight({arg0})` |
| GetHardcoreTracking | stub | not applicable in Fallout 4: FNV hardcore mode; FO4 survival differs |
| SetPerkLevel | stub | library pending: needs BGSPerk entry-point accessors (FO4 entry points differ) |
| GetProjectileRefImpactRef | mapped | `Fusion:JIP.GetProjectileRefImpactRef({self})` |
| SetOnProjectileImpactEventHandler | stub | not in the library spec |
| GetNoteRead | mapped | `Fusion:JIP.GetNoteRead({arg0})` |
| SetOnNoteAddedEventHandler | stub | not in the library spec |
| SetOnUseAidItemEventHandler | stub | converter lowering: converter: event handler UDF lowered to Actor.OnItemEquipped for ingestibles |
| ToggleVanityWheel | mapped | `Fusion:JIP.ToggleVanityWheel({arg0})` |
| ToggleHUDCursor | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetHardcoreStageThreshold | stub | not applicable in Fallout 4: FNV hardcore mode; FO4 survival differs |
| SetHardcoreStageThreshold | stub | not applicable in Fallout 4: FNV hardcore mode; FO4 survival differs |
| GetHardcoreStageEffect | stub | not applicable in Fallout 4: FNV hardcore mode; FO4 survival differs |
| SetHardcoreStageEffect | stub | not applicable in Fallout 4: FNV hardcore mode; FO4 survival differs |
| ClearModelAltTextures | stub | library pending: needs the Fallout 4 ARMO record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetCreatureSoundsTemplate | stub | not applicable in Fallout 4: FNV creature sound template |
| SetCreatureSoundsTemplate | stub | not applicable in Fallout 4: FNV creature sound template |
| GetDebugModeState | mapped | `Fusion:JIP.GetDebugModeState({arg0})` |
| GetProjectileRefImpactMaterial | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| FreezeTime | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetConditionDamagePenalty | stub | not applicable in Fallout 4: FNV item condition |
| SetConditionDamagePenalty | stub | not applicable in Fallout 4: FNV item condition |
| ToggleBipedSlotVisibility | mapped | `Fusion:JIP.ToggleBipedSlotVisibility({arg0}, {arg1})` |
| SetOnReloadWeaponEventHandler | stub | converter lowering: converter: event handler UDF lowered to RegisterForAnimationEvent(actor, "reloadComplete") + OnAnimationEvent |
| AddTileFromTemplate | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| UpdatePlayer3D | mapped | `Fusion:JIP.UpdatePlayer3D()` |
| GetArrayValue | stub | the return type depends on the element type (ar_GetFloatAt / GetStringAt / GetFormAt): converter (lowering) work |
| SetOnRagdollEventHandler | stub | library pending: needs a ragdoll-state hook |
| PushActorNoRagdoll | mapped | `Fusion:JIP.PushActorNoRagdoll({self} as Actor, {arg0}, {arg1}, {arg2}, {arg3})` |
| SetUIFloatGradual | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| CloseActiveMenu | stub | FO4 equivalent not translated yet (fo4: F4SE UI.CloseMenu(asMenu)) |
| ReloadCloudTextures | stub | library pending: needs the Fallout 4 WTHR record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| ToggleImmortalMode | mapped | `Debug.SetGodMode({arg0})` |
| GetBodyPartVATSTarget | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetLinearVelocity | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetEquippedArmorRefs | stub | FO4 equivalent not translated yet (fo4: F4SE Actor.GetWornItem(slot) per slot) |
| GetHitNode | stub | library pending: needs a hit-data hook: FO4's OnHit does not report damage amounts |
| InsertNode | mapped | `Fusion:JIP.InsertNode({arg0}, {arg1}, {arg2})` |
| AttachModel | mapped | `Fusion:JIP.AttachModel({arg0}, {arg1}, {arg2})` |
| SynchronizePosition | mapped | `Fusion:JIP.SynchronizePosition({self}, {arg0}, {arg1}, {arg2}, {arg3})` |
| ToggleCameraCollision | mapped | `Fusion:JIP.ToggleCameraCollision({arg0})` |
| InitRockItLauncher | stub | not applicable in Fallout 4: FNV Rock-It Launcher data |
| ForceClimate | stub | library pending: needs the Fallout 4 CLMT record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| GetInFactionList | stub | FO4 equivalent not translated yet (fo4: loop over the FormList with Actor.IsInFaction) |
| LeveledListHasFormDeep | stub | library pending: needs TESLeveledList entry accessors (FO4 Papyrus only has AddForm/Revert) |
| GetActorTiltAngle | mapped | `Fusion:JIP.GetActorTiltAngle({self} as Actor, \` |
| SetActorTiltAngle | mapped | `Fusion:JIP.SetActorTiltAngle({self} as Actor, \` |
| ReloadCharController | mapped | `Fusion:JIP.ReloadCharController({self} as Actor)` |
| GetRandomInRange | mapped | `Fusion:JIP.GetRandomInRange({arg0}, {arg1})` |
| ModelHasBlock | mapped | `Fusion:JIP.ModelHasBlock({arg0}, {arg1})` |
| GetGroundMaterial | mapped | `Fusion:JIP.GetGroundMaterial({self} as Actor)` |
| ShowLevelUpMenuEx | mapped | `Fusion:JIP.ShowLevelUpMenuEx({arg0})` |
| GetRayCastRef | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetRayCastMaterial | mapped | `Fusion:JIP.GetRayCastMaterial({self}, {arg0}, {arg1})` |
| FireWeaponEx | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetArmorEffectiveDT | stub | library pending: needs an FO4 inventory (BGSInventoryList) accessor |
| GetArmorEffectiveDR | stub | library pending: needs an FO4 inventory (BGSInventoryList) accessor |
| GetActorGravityMult | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetActorGravityMult | mapped | `Fusion:JIP.SetActorGravityMult({self} as Actor, {arg0})` |
| ToggleHitEffects | mapped | `Fusion:JIP.ToggleHitEffects({arg0})` |
| ToggleNoMovementCombat | mapped | `Fusion:JIP.ToggleNoMovementCombat({arg0})` |
| ToggleTeammateKillable | mapped | `Fusion:JIP.ToggleTeammateKillable({self} as Actor, {arg0})` |
| ToggleNoGunWobble | mapped | `Fusion:JIP.ToggleNoGunWobble({self} as Actor, {arg0})` |
| RewardXPExact | stub | FO4 equivalent not translated yet (fo4: Game.RewardPlayerXP(aiAmount)) |
| GetHitExtendedFlag | stub | library pending: needs a hit-data hook: FO4's OnHit does not report damage amounts |
| ClearDeadActors | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetCameraMovement | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetHotkeyItemRef | stub | not applicable in Fallout 4: FNV hotkey slots; FO4 favourites are a different system (Actor.MarkItemAsFavorite) |
| GetCollisionNodes | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetChildBlocks | mapped | `Fusion:JIP.GetChildBlocks({self}, {arg0}, {arg1})` |
| GetBlockTextureSet | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetReticleNode | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| EquippedWeaponHasModType | stub | FO4 equivalent not translated yet (fo4: Fusion:Weapons.GetEquippedWeaponMods(akActor)) |
| GetPosEx | stub | converter lowering: three output variables: the converter assigns GetPositionX/Y/Z() |
| GetAngleEx | stub | converter lowering: three output variables: the converter assigns GetAngleX/Y/Z() |
| ToggleMouseMovement | stub | library pending: needs an input hook |
| SetTextureTransformKey | stub | not applicable in Fallout 4: FNV NiTextureTransformController keys; FO4 uses BGSM UV animation |
| AttachExtraCamera | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| ProjectExtraCamera | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| AttachUIXML | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| AttachUIComponent | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| RenameNifBlock | mapped | `Fusion:JIP.RenameNifBlock({self}, {arg0}, {arg1}, {arg2})` |
| RemoveNifBlock | mapped | `Fusion:JIP.RemoveNifBlock({self}, {arg0}, {arg1})` |
| SetInternalMarker | stub | not applicable in Fallout 4: editor-marker flag of FNV forms |
| FailQuest | mapped | `Fusion:JIP.FailQuest({arg0})` |
| PlayAnimSequence | stub | FO4 equivalent not translated yet (fo4: ObjectReference.PlayGamebryoAnimation(asSequence)) |
| RemoveAllPerks | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetPointRayCastPos | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| TogglePlayerSneaking | stub | FO4 equivalent not translated yet (fo4: Actor.StartSneaking()) |
| GetActorMovementFlags | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetTranslatedPos | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetHitBaseWeaponDamage | stub | library pending: needs a hit-data hook: FO4's OnHit does not report damage amounts |
| GetHitFatigueDamage | stub | not applicable in Fallout 4: FNV fatigue; Fallout 4 has none |
| RefreshAnimData | mapped | `Fusion:JIP.RefreshAnimData({self} as Actor)` |
| GetNifBlockTranslationAlt | stub | converter lowering: output-variable form of GetNifBlockTranslation: the converter reads ar_GetFloatAt(Fusion:JIP.GetNifBlockTranslation(...), 0..2) |
| GetNifBlockRotationAlt | stub | converter lowering: output-variable form of GetNifBlockRotation: the converter reads ar_GetFloatAt(Fusion:JIP.GetNifBlockRotation(...), 0..2) |
| GetLinearVelocityAlt | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetAngularVelocityAlt | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetAngularVelocityEx | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetActorVelocityAlt | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetCollisionObjProperty | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetCollisionObjProperty | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetCollisionObjLayerType | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetCollisionObjLayerType | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetRefrModelPath | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| AttachLine | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| IsSpellTargetList | stub | library pending: needs FO4 MagicItem effect-list / ActiveEffect accessors (not in vanilla Papyrus or F4SE) |
| GetExcludedCombatActions | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetExcludedCombatActions | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| SetArmorConditionPenalty | stub | not applicable in Fallout 4: FNV item condition |
| PlaySound3DNode | stub | library pending: needs the Fallout 4 SOUN record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / BSSoundHandle access |
| GetReticlePosAlt | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetLightAmountAtPoint | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| TransformWorldToLocal | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetAnglesBetweenPoints | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| GetP2PRayCastRange | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |
| WeaponHasModType | stub | FO4 equivalent not translated yet (fo4: Fusion:Items.GetInstanceMods(owner)) |
| ProjectUITile | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| RotateAroundPoint | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetStringUIDimensions | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| ToggleNodeCollision | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetAllPerks | stub | library pending: needs an FO4 Actor/TESNPC/AI-process accessor (not in vanilla Papyrus or F4SE) |
| GetEditorPosition | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetWorldspacePersistentCell | stub | library pending: needs the Fallout 4 WRLD record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| ScrollMouseWheel | stub | library pending: needs an input hook |
| GetCellNorthRotation | stub | library pending: needs the Fallout 4 CELL record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| RefHasExtraData | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| GetRefExtraData | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| SetRefExtraData | stub | library pending: needs an FO4 TESObjectREFR/3D/havok accessor (not in vanilla Papyrus or F4SE) |
| TogglePurgeOnUnload | stub | not applicable in Fallout 4: JIP engine toggle |
| GetProjectileLight | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| SetProjectileLight | stub | library pending: needs the Fallout 4 PROJ record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table / Projectile reference data |
| IsItemUnique | stub | library pending: needs an FO4 inventory (BGSInventoryList) accessor |
| GetMenuItemListRefs | stub | not applicable in Fallout 4: FNV menu tile system (XML UI, tile paths); FO4 menus are Scaleform and have no tiles |
| GetSelfAsInventoryRef | stub | library pending: needs an FO4 inventory (BGSInventoryList) accessor |
| SetDamageToArmorMaxPercent | stub | not applicable in Fallout 4: FNV item condition |
| RegisterSRScript | stub | not applicable in Fallout 4: NVSE script-runtime internals (variables, blocks, events of FNV's script engine); Papyrus scripts are compiled with fixed variables and events |
| SetAmmoCasing | stub | library pending: needs the Fallout 4 AMMO record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table |
| AssignKeyword | mapped | `Fusion:JIP.AssignKeyword({arg0}, {arg1})` |
| HasKeyword | mapped | `Fusion:JIP.HasKeyword({arg0}, {arg1})` |
| GetKeywordForms | mapped | `Fusion:JIP.GetKeywordForms({arg0})` |
| ToggleDepthClear | stub | not applicable in Fallout 4: JIP renderer toggle |
| HasKeywordCond | stub | not applicable in Fallout 4: condition-only function; FO4 conditions cannot call plugin functions |
| GetStringHash | stub | library pending: JIP's hash values (scripts compare them to precomputed constants) need the same algorithm; not reproduced |
| CalculateShotsPerSec | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| IsAttackQueued | stub | library pending: needs the Fallout 4 WEAP record layout in CommonLibF4; JIP's trait/flag IDs are FNV's and need a mapping table (gameplay lane covers instance stats in Fusion:Weapons) |
| GetReticleTargetLimb | stub | library pending: needs an engine accessor (FNV internals; the FO4 equivalent needs reverse engineering) |

## JohnnyGuitar commands

| Command | Status | Target / reason |
|---|---|---|
| JGLegacyWorldToScreen | stub | library pending: Projects a world point (or a reference's node) to screen coordinates (out x, y, z). Needs the Fallout 4 world camera's NiCamera::WorldPtToScreenPt3 via Address Library; would return Float[3]. |
| ToggleLevelUpMenu | stub | not applicable in Fallout 4: Suppresses FNV's automatic level-up menu; Fallout 4 levels up through the perk chart, opened by the player. |
| IsLevelUpMenuEnabled | stub | not applicable in Fallout 4: Suppresses FNV's automatic level-up menu; Fallout 4 levels up through the perk chart, opened by the player. |
| GetBaseEffectAV | mapped | `Fusion:JohnnyGuitar.GetBaseEffectAV({arg0} as MagicEffect)` |
| GetBaseEffectArchetype | mapped | `Fusion:JohnnyGuitar.GetBaseEffectArchetype({arg0} as MagicEffect)` |
| IsCellVisited | stub | library pending: Whether the player has visited a cell / its reset timer has expired. Needs TESObjectCELL flags and the cell detach time from the save. |
| IsCellExpired | stub | library pending: Whether the player has visited a cell / its reset timer has expired. Needs TESObjectCELL flags and the cell detach time from the save. |
| MD5File | mapped | `Fusion:JohnnyGuitar.MD5File({arg0})` |
| SHA1File | mapped | `Fusion:JohnnyGuitar.SHA1File({arg0})` |
| TogglePipBoy | mapped | `Fusion:JohnnyGuitar.TogglePipBoy({arg0})` |
| GetCalculatedWeaponDPS | stub | library pending: Damage per second of a weapon (and condition). Needs the Fallout 4 weapon instance stats (Fusion:Weapons.GetAttackDamage / GetSpeed) and an agreed DPS formula; Fallout 4 has no condition. |
| GetInteriorLightingTraitNumeric | stub | library pending: Reads / writes interior cell lighting fields (ambient, fog, directional) by FNV trait index. Needs a trait-index map onto Fallout 4's INTERIOR_DATA / BGSLightingTemplate layout. |
| SetInteriorLightingTraitNumeric | stub | library pending: Reads / writes interior cell lighting fields (ambient, fog, directional) by FNV trait index. Needs a trait-index map onto Fallout 4's INTERIOR_DATA / BGSLightingTemplate layout. |
| GetPixelFromBMP | stub | returns Int[]: the command writes the results into named script variables |
| GetWorldSpaceMapTexture | stub | not applicable in Fallout 4: FNV worldspace map texture path; Fallout 4's Pip-Boy map is a per-worldspace mesh/texture set chosen by the map menu. |
| Jump | stub | library pending: Makes the actor jump. Needs the Fallout 4 jump animation action (ActionJump) through the actor's animation graph. |
| SetCameraShake | mapped | `Game.ShakeCamera(None, {arg0}, {arg1})` |
| StopVATSCam | stub | library pending: Ends the VATS kill camera. Needs the VATS manager's kill-cam state (Address Library). |
| GetIMODAnimatable | stub | library pending: Image space modifier "animatable" flag. Needs the TESImageSpaceModifier flags field. |
| SetIMODAnimatable | stub | library pending: Image space modifier "animatable" flag. Needs the TESImageSpaceModifier flags field. |
| GetEditorID | mapped | `Fusion:JohnnyGuitar.GetEditorID({arg0})` |
| GetJohnnyPatch | stub | not applicable in Fallout 4: Whether a JohnnyGuitar engine patch is enabled; those patches fix FNV engine bugs. |
| SetVelEx | stub | library pending: Sets an actor's velocity on three axes. Needs the character controller (bhkCharacterController) velocity. |
| NullArgs | stub | not applicable in Fallout 4: Debugging aids for the FNV executable (memory addresses, breakpoint, heap size). |
| GetMediaSetTraitNumeric | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| SetMediaSetTraitNumeric | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| GetMediaSetTraitString | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| SetMediaSetTraitString | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| GetMediaSetTraitSound | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| SetMediaSetTraitSound | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| GetWeapon1stPersonModel | stub | library pending: Weapon model paths / 1st-person static per mod combination. Fallout 4 weapon models come from the WEAP model and OMODs; needs TESModel access on TESObjectWEAP and a mapping of FNV mod-combination indices. |
| SetWeapon1stPersonModel | stub | not in the library spec |
| GetBufferedCellsAlt | stub | library pending: Array of the cells in the cell buffer. Needs TES grid / interior buffer iteration. |
| GetTimePlayed | mapped | `Fusion:JohnnyGuitar.GetTimePlayed({arg0})` |
| GetActorValueModifierAlt | stub | library pending: Actor value modifier (permanent / temporary / damage) by FNV code. Needs ActorValueStorage modifiers per actor. |
| AsmBreak | stub | not applicable in Fallout 4: Debugging aids for the FNV executable (memory addresses, breakpoint, heap size). |
| RefAddr | stub | not applicable in Fallout 4: Debugging aids for the FNV executable (memory addresses, breakpoint, heap size). |
| GetMusicTypePath | stub | library pending: Music type file path and attenuation. Fallout 4 BGSMusicType holds tracks, not one path; needs a per-track mapping. |
| GetMusicTypeDB | stub | library pending: Music type file path and attenuation. Fallout 4 BGSMusicType holds tracks, not one path; needs a per-track mapping. |
| SetMusicTypeDB | stub | library pending: Music type file path and attenuation. Fallout 4 BGSMusicType holds tracks, not one path; needs a per-track mapping. |
| EditorIDToFormID | mapped | `Fusion:JohnnyGuitar.EditorIDToFormID({arg0})` |
| GetRegionWeatherOverride | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| SetRegionWeatherOverride | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| GetRegionWeatherPriority | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| SetRegionWeatherPriority | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| IsWeatherInRegion | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| RemoveRegionWeather | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| AddRegionWeather | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| GetRegionWeathers | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| ClearRegionWeathers | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| StopSoundAlt | mapped | `Fusion:JohnnyGuitar.StopSoundAlt({arg0} as Sound, {arg1}, {arg2})` |
| RemovePrimitive | stub | library pending: Trigger-box primitive of a reference. Needs ExtraPrimitive access. |
| GetPrimitiveType | stub | library pending: Trigger-box primitive of a reference. Needs ExtraPrimitive access. |
| GetBaseScale | stub | library pending: Base scale of a form (NPC height / object). Needs TESNPC height and the base scale fields. |
| GetCustomMapMarker | stub | library pending: The player's custom map marker. Needs PlayerCharacter's custom marker reference and the map menu marker data. |
| UnsetAV | mapped | `Fusion:JohnnyGuitar.UnsetAV({self} as Actor, {arg0})` |
| UnforceAV | stub | library pending: Removes a set / forced actor value so the base applies again. Needs ActorValueStorage access. |
| ToggleNthPipboyLight | stub | not applicable in Fallout 4: FNV Pip-Boy light slots; Fallout 4 has one Pip-Boy light (player toggles it). |
| SetBipedIconPathAlt | stub | not applicable in Fallout 4: FNV biped icon path (inventory icons per gender); Fallout 4 has no inventory icons. |
| GetFacegenModelFlag | stub | not applicable in Fallout 4: FNV FaceGen geometry/texture sliders and model flags; Fallout 4 faces use morphs, head parts and BGSCharacterTint. |
| SetFacegenModelFlag | stub | not applicable in Fallout 4: FNV FaceGen geometry/texture sliders and model flags; Fallout 4 faces use morphs, head parts and BGSCharacterTint. |
| GetRaceBodyModelPath | stub | library pending: Race body/head model paths and DATA flags. Fallout 4 TESRace keeps flags and skeleton/model data in a different layout; needs field mapping. |
| SetEquipType | stub | FO4 equivalent not translated yet (fo4: F4SE Form.SetEquipType(EquipSlot)) |
| GetFactionMembers | mapped | `Fusion:JohnnyGuitar.GetFactionMembers({arg0}, {arg1})` |
| GetRaceHeadModelPath | stub | library pending: Race body/head model paths and DATA flags. Fallout 4 TESRace keeps flags and skeleton/model data in a different layout; needs field mapping. |
| GetDefaultHeapSize | stub | not applicable in Fallout 4: Debugging aids for the FNV executable (memory addresses, breakpoint, heap size). |
| Get3DDistanceBetweenNiNodes | mapped | `Fusion:JohnnyGuitar.Get3DDistanceBetweenNiNodes({arg0}, {arg1}, {arg2}, {arg3})` |
| Get3DDistanceToNiNode | mapped | `Fusion:JohnnyGuitar.Get3DDistanceToNiNode({self}, {arg0}, {arg1}, {arg2}, {arg3})` |
| Get3DDistanceFromHitToNiNode | stub | library pending: Distance from the last hit position to a node. Needs the actor's last hit data (ActorProcess hit data). |
| GetVector3DDistance | mapped | `Fusion:JohnnyGuitar.GetVector3DDistance({arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5})` |
| GetLinearVelocity | stub | library pending: Havok linear velocity of a node (out x, y, z). Needs bhkNPCollisionObject / hknp body velocity. |
| GetLifeState | mapped | `Fusion:JohnnyGuitar.GetLifeState({self} as Actor)` |
| GetRaceFlag | mapped | `Fusion:JohnnyGuitar.GetRaceFlag({arg0}, {arg1})` |
| SetRaceFlag | stub | library pending: Race body/head model paths and DATA flags. Fallout 4 TESRace keeps flags and skeleton/model data in a different layout; needs field mapping. |
| GetContainerSound | stub | library pending: Container open/close sounds. Needs TESObjectCONT sound fields. |
| SetContainerSound | stub | library pending: Container open/close sounds. Needs TESObjectCONT sound fields. |
| SetJohnnyOnDyingEventHandler | stub | converter lowering: fo4: RegisterForRemoteEvent(akActor, "OnDying") + Event Actor.OnDying |
| SetJohnnyOnStartQuestEventHandler | mapped | `Fusion:JohnnyGuitar.SetJohnnyOnStartQuestEventHandler({arg0}, {arg1}, {arg2})` |
| SetJohnnyOnStopQuestEventHandler | mapped | `Fusion:JohnnyGuitar.SetJohnnyOnStopQuestEventHandler({arg0}, {arg1}, {arg2})` |
| DisableMuzzleFlashLights | mapped | `Fusion:JohnnyGuitar.DisableMuzzleFlashLights({arg0})` |
| SetCustomMapMarkerIcon | mapped | `Fusion:JohnnyGuitar.SetCustomMapMarkerIcon({arg0}, {arg1})` |
| GetCreatureCombatSkill | stub | not applicable in Fallout 4: FNV creature combat skill; Fallout 4 has no creature/NPC distinction or skills. |
| SetExplosionSound | stub | library pending: Explosion / projectile sound slots. Needs BGSExplosion / BGSProjectile sound fields. |
| SetProjectileSound | stub | library pending: Explosion / projectile sound slots. Needs BGSExplosion / BGSProjectile sound fields. |
| SetWeaponWorldModelPath | stub | library pending: Weapon model paths / 1st-person static per mod combination. Fallout 4 weapon models come from the WEAP model and OMODs; needs TESModel access on TESObjectWEAP and a mapping of FNV mod-combination indices. |
| Clamp | mapped | `Fusion:JohnnyGuitar.Clamp({arg0}, {arg1}, {arg2})` |
| Remap | mapped | `Fusion:JohnnyGuitar.Remap({arg0}, {arg1}, {arg2}, {arg3}, {arg4})` |
| Lerp | mapped | `Fusion:JohnnyGuitar.Lerp({arg0}, {arg1}, {arg2})` |
| SetJohnnySeenDataEventHandler | stub | library pending: Event handler (seen data / challenge complete / perk added or removed / crosshair target change / actor value change / NPC dialogue response / subtitle). Needs a FusionPapyrus engine hook sending a custom Papyrus event; Fallout 4 has no script event for these. |
| SetJohnnyOnLimbGoneEventHandler | stub | converter lowering: fo4: RegisterForRemoteEvent(akActor, "OnCripple") + Event Actor.OnCripple |
| Sign | mapped | `Fusion:JohnnyGuitar.Sign({arg0})` |
| AddTerminalMenuItem | stub | library pending: Adds / edits / removes terminal menu items (text, note, submenu, flags). Fallout 4 BGSTerminal::menuItems is read by the Get* natives; editing needs BGSLocalizedString allocation and terminal menu refresh. |
| GetTerminalMenuItemText | mapped | `Fusion:JohnnyGuitar.GetTerminalMenuItemText({arg0} as Terminal, {arg1}, {arg2})` |
| SetTerminalMenuItemText | stub | library pending: Adds / edits / removes terminal menu items (text, note, submenu, flags). Fallout 4 BGSTerminal::menuItems is read by the Get* natives; editing needs BGSLocalizedString allocation and terminal menu refresh. |
| GetTerminalMenuItemNote | mapped | `Fusion:JohnnyGuitar.GetTerminalMenuItemNote({arg0} as Terminal, {arg1})` |
| SetTerminalMenuItemNote | stub | library pending: Adds / edits / removes terminal menu items (text, note, submenu, flags). Fallout 4 BGSTerminal::menuItems is read by the Get* natives; editing needs BGSLocalizedString allocation and terminal menu refresh. |
| GetTerminalMenuItemSubmenu | mapped | `Fusion:JohnnyGuitar.GetTerminalMenuItemSubmenu({arg0} as Terminal, {arg1})` |
| SetTerminalMenuItemSubmenu | stub | library pending: Adds / edits / removes terminal menu items (text, note, submenu, flags). Fallout 4 BGSTerminal::menuItems is read by the Get* natives; editing needs BGSLocalizedString allocation and terminal menu refresh. |
| GetRunSpeed | mapped | `Fusion:JohnnyGuitar.GetRunSpeed({self} as Actor)` |
| DisableMenuArrowKeys | stub | not applicable in Fallout 4: FNV menu keyboard navigation toggle. |
| EnableMenuArrowKeys | stub | not applicable in Fallout 4: FNV menu keyboard navigation toggle. |
| GetQuestFailed | mapped | `Fusion:JohnnyGuitar.GetQuestFailed({arg0})` |
| SetJohnnyOnChallengeCompleteEventHandler | stub | library pending: Event handler (seen data / challenge complete / perk added or removed / crosshair target change / actor value change / NPC dialogue response / subtitle). Needs a FusionPapyrus engine hook sending a custom Papyrus event; Fallout 4 has no script event for these. |
| GetTerminalMenuItemCount | mapped | `Fusion:JohnnyGuitar.GetTerminalMenuItemCount({arg0} as Terminal)` |
| GetPipBoyMode | mapped | `Fusion:JohnnyGuitar.GetPipBoyMode()` |
| GetWeaponVATSTraitNumeric | stub | not applicable in Fallout 4: FNV weapon VATS special-attack data (VATS form); Fallout 4 weapons have no VATS attack record. |
| SetWeaponVATSTraitNumeric | stub | not applicable in Fallout 4: FNV weapon VATS special-attack data (VATS form); Fallout 4 weapons have no VATS attack record. |
| RemoveTerminalMenuItem | stub | library pending: Adds / edits / removes terminal menu items (text, note, submenu, flags). Fallout 4 BGSTerminal::menuItems is read by the Get* natives; editing needs BGSLocalizedString allocation and terminal menu refresh. |
| SetWorldSpaceMapTexture | stub | not applicable in Fallout 4: FNV worldspace map texture path; Fallout 4's Pip-Boy map is a per-worldspace mesh/texture set chosen by the map menu. |
| GetFormOverrideIndex | mapped | `Fusion:JohnnyGuitar.GetFormOverrideIndex({arg0})` |
| SetJohnnyOnCrosshairEventHandler | stub | library pending: Event handler (seen data / challenge complete / perk added or removed / crosshair target change / actor value change / NPC dialogue response / subtitle). Needs a FusionPapyrus engine hook sending a custom Papyrus event; Fallout 4 has no script event for these. |
| GetSequenceAnimGroup | stub | not applicable in Fallout 4: FNV animation group of a playing sequence; Fallout 4 animates through behaviour graphs. |
| QueueObjectiveText | stub | FO4 equivalent not translated yet (fo4: Debug.Notification(asText)) |
| QueueCinematicText | stub | FO4 equivalent not translated yet (fo4: Debug.Notification(asText)) |
| ar_SortEditor | mapped | `Fusion:JohnnyGuitar.ar_SortEditor({arg0}, {arg1})` |
| SetUIUpdateSound | stub | not applicable in Fallout 4: FNV UI update sounds (quest/reputation/skill update stingers). |
| GetActorValueAlt | stub | FO4 equivalent not translated yet (fo4: Actor.GetValue(ActorValue)) |
| ModActorValueAlt | stub | FO4 equivalent not translated yet (fo4: Actor.ModValue(ActorValue, afAmount)) |
| SetActorValueAlt | stub | FO4 equivalent not translated yet (fo4: Actor.SetValue(ActorValue, afValue)) |
| ForceActorValueAlt | stub | FO4 equivalent not translated yet (fo4: Actor.ModValue(ActorValue, afValue - Actor.GetValue(ActorValue))) |
| DamageActorValueAlt | stub | FO4 equivalent not translated yet (fo4: Actor.DamageValue(ActorValue, afAmount)) |
| RestoreActorValueAlt | stub | FO4 equivalent not translated yet (fo4: Actor.RestoreValue(ActorValue, afAmount)) |
| HighlightBodyPartAlt | stub | not applicable in Fallout 4: FNV VATS body-part / target highlighting. |
| DeactivateAllHighlightsAlt | stub | not applicable in Fallout 4: FNV VATS body-part / target highlighting. |
| SetJohnnyOnCompleteQuestEventHandler | stub | converter lowering: fo4: RegisterForRemoteEvent(akQuest, "OnStageSet") + Event Quest.OnStageSet checking IsCompleted() / GetQuestFailed |
| SetJohnnyOnFailQuestEventHandler | stub | converter lowering: fo4: RegisterForRemoteEvent(akQuest, "OnStageSet") + Event Quest.OnStageSet checking IsCompleted() / GetQuestFailed |
| IsDLLLoaded | mapped | `Fusion:JohnnyGuitar.IsDLLLoaded({arg0}, {arg1})` |
| SetJohnnyOnSettingsUpdateEventHandler | stub | not applicable in Fallout 4: FNV engine event (settings menu, AI process level, radio sound attach, menu selection, barter take-back, reputation) with no Fallout 4 counterpart. |
| GetQuestDelay | stub | FO4 equivalent not translated yet (fo4: Fusion:Geck.GetQuestDelay(akQuest, afDefault)) |
| GetNearestCompassHostileDirection | mapped | `Fusion:JohnnyGuitar.GetNearestCompassHostileDirection({arg0})` |
| GetNearestCompassHostile | stub | library pending: Hostiles shown on the HUD compass. Needs the HUD compass marker list (Fallout 4 HUDMarkerData) or the player's combat targets. |
| RefreshIdle | stub | library pending: Re-evaluates the actor's idle. Needs Actor::UpdateAnimation / idle reset via Address Library. |
| SetNoteRead | stub | library pending: Marks a note (holotape) read. Needs BGSNote read flag. |
| SetDisablePlayerControlsHUDVisibilityFlags | mapped | `Fusion:JohnnyGuitar.SetDisablePlayerControlsHUDVisibilityFlags({arg0})` |
| GetCameraTranslation | stub | returns Float[]: the command writes the results into named script variables |
| IsCompassHostile | mapped | `Fusion:JohnnyGuitar.IsCompassHostile({self})` |
| SetMessageIconPath | stub | not applicable in Fallout 4: FNV message box icon path; Fallout 4 messages have no icon. |
| GetMessageIconPath | stub | not applicable in Fallout 4: FNV message box icon path; Fallout 4 messages have no icon. |
| ExitGameAlt | stub | not applicable in Fallout 4: Quits FNV to the desktop without prompts; there is no script-driven quit in Fallout 4 and FusionPapyrus will not add one. |
| ToggleCombatMusic | stub | library pending: Suppresses combat music. Needs a hook on the music manager's combat music state. |
| IsCombatMusicEnabled | stub | library pending: Suppresses combat music. Needs a hook on the music manager's combat music state. |
| SetJohnnyOnAddPerkEventHandler | stub | library pending: Event handler (seen data / challenge complete / perk added or removed / crosshair target change / actor value change / NPC dialogue response / subtitle). Needs a FusionPapyrus engine hook sending a custom Papyrus event; Fallout 4 has no script event for these. |
| SetJohnnyOnRemovePerkEventHandler | stub | library pending: Event handler (seen data / challenge complete / perk added or removed / crosshair target change / actor value change / NPC dialogue response / subtitle). Needs a FusionPapyrus engine hook sending a custom Papyrus event; Fallout 4 has no script event for these. |
| IsHostilesNearby | stub | library pending: Hostiles shown on the HUD compass. Needs the HUD compass marker list (Fallout 4 HUDMarkerData) or the player's combat targets. |
| ModNthTempEffectTimeLeft | stub | library pending: Changes the time left of the actor's Nth temporary effect. Needs ActiveEffect list access (Fusion:FO76 has ActiveEffect natives). |
| GetWeaponWorldModelPath | stub | library pending: Weapon model paths / 1st-person static per mod combination. Fallout 4 weapon models come from the WEAP model and OMODs; needs TESModel access on TESObjectWEAP and a mapping of FNV mod-combination indices. |
| GetBodyPartTraitString | stub | library pending: Body part data string (node names, models). Needs BGSBodyPartData part layout. |
| GetActorEffectType | mapped | `Fusion:JohnnyGuitar.GetActorEffectType({arg0} as Spell)` |
| GetTextureWidth | mapped | `Fusion:JohnnyGuitar.GetTextureWidth({arg0}, {arg1})` |
| GetTextureHeight | mapped | `Fusion:JohnnyGuitar.GetTextureHeight({arg0})` |
| GetTextureFormat | mapped | `Fusion:JohnnyGuitar.GetTextureFormat({arg0})` |
| GetTextureMipMapCount | mapped | `Fusion:JohnnyGuitar.GetTextureMipMapCount({arg0})` |
| GetCalculatedSpread | stub | library pending: Current weapon spread of the actor. Needs the aim model's current cone of fire (Actor::GetCurrentSpread via Address Library). |
| SendStealingAlarm | stub | FO4 equivalent not translated yet (fo4: ObjectReference.SendStealAlarm(akThief)) |
| ApplyWeaponPoison | stub | not applicable in Fallout 4: Fallout 4 weapons cannot be poisoned. |
| GetTalkingActivatorActor | stub | library pending: Voice actor (NPC) of a talking activator. Needs BGSTalkingActivator voice type field. |
| GetPlayerKarmaTitle | stub | not applicable in Fallout 4: FNV karma title; Fallout 4 has no karma (see the karma/reputation conversion). |
| GetCompassHostiles | stub | library pending: Hostiles shown on the HUD compass. Needs the HUD compass marker list (Fallout 4 HUDMarkerData) or the player's combat targets. |
| ToggleDisableSaves | stub | library pending: Blocks saving. Needs a hook on BGSSaveLoadManager save requests. |
| SetJohnnyOnRenderUpdateEventHandler | mapped | `Fusion:JohnnyGuitar.SetJohnnyOnRenderUpdateEventHandler({arg0}, {arg1}, {arg2})` |
| WorldToScreen | stub | library pending: Projects a world point (or a reference's node) to screen coordinates (out x, y, z). Needs the Fallout 4 world camera's NiCamera::WorldPtToScreenPt3 via Address Library; would return Float[3]. |
| FaceGenGetNthProperty | stub | not applicable in Fallout 4: FNV FaceGen geometry/texture sliders and model flags; Fallout 4 faces use morphs, head parts and BGSCharacterTint. |
| FaceGenSetNthProperty | stub | not applicable in Fallout 4: FNV FaceGen geometry/texture sliders and model flags; Fallout 4 faces use morphs, head parts and BGSCharacterTint. |
| FaceGenRefreshAppearance | stub | not applicable in Fallout 4: FNV FaceGen geometry/texture sliders and model flags; Fallout 4 faces use morphs, head parts and BGSCharacterTint. |
| SendTrespassAlarmAlt | stub | FO4 equivalent not translated yet (fo4: Actor.SendTrespassAlarm(Game.GetPlayer())) |
| IsCrimeOrEnemy | stub | library pending: Whether the actor is hostile or a crime target to the player. Needs Actor::GetFactionReaction / crime faction checks. |
| GetAvailablePerks | stub | library pending: Array of perks the player can take now. Needs perk-chart eligibility (conditions per rank). |
| GetThresholdedActorValue | stub | library pending: Actor value after FNV thresholds (limb condition bands). Needs a defined Fallout 4 equivalent. |
| GetEffectShaderTraitNumeric | stub | library pending: Effect shader fields and textures. Needs a trait-index map onto Fallout 4's TESEffectShader layout. |
| SetEffectShaderTraitNumeric | stub | library pending: Effect shader fields and textures. Needs a trait-index map onto Fallout 4's TESEffectShader layout. |
| GetEffectShaderTexturePath | stub | library pending: Effect shader fields and textures. Needs a trait-index map onto Fallout 4's TESEffectShader layout. |
| SetEffectShaderTexturePath | stub | library pending: Effect shader fields and textures. Needs a trait-index map onto Fallout 4's TESEffectShader layout. |
| GetSystemColor | stub | not applicable in Fallout 4: FNV HUD system colours (HUD colour settings); Fallout 4 uses fHUDColor INI / settings. |
| RGBtoHSV | stub | returns Float[]: the command writes the results into named script variables |
| HSVtoRGB | stub | returns Float[]: the command writes the results into named script variables |
| GetLocationSpecificLoadScreensOnly | stub | not applicable in Fallout 4: FNV loading-screen option. |
| GetArmorAltTextures | stub | library pending: Alternate textures (MODS) of a model. Fallout 4 uses material swaps (BGSMaterialSwap); needs TESModel swap access and a texture-set to material-swap mapping. |
| GetIdleMarkerTraitNumeric | stub | library pending: Idle marker flags, timer and animation list. Needs BGSIdleMarker layout. |
| GetIdleMarkerAnimations | stub | library pending: Idle marker flags, timer and animation list. Needs BGSIdleMarker layout. |
| SetIdleMarkerTraitNumeric | stub | library pending: Idle marker flags, timer and animation list. Needs BGSIdleMarker layout. |
| SetIdleMarkerAnimation | stub | library pending: Idle marker flags, timer and animation list. Needs BGSIdleMarker layout. |
| SetIdleMarkerAnimations | stub | library pending: Idle marker flags, timer and animation list. Needs BGSIdleMarker layout. |
| GetWeaponAltTextures | stub | library pending: Alternate textures (MODS) of a model. Fallout 4 uses material swaps (BGSMaterialSwap); needs TESModel swap access and a texture-set to material-swap mapping. |
| GetRefActivationPromptOverride | stub | library pending: Activation prompt text of a reference. Fallout 4 activators use ACTI activate text override; needs per-reference extra data. |
| SetRefActivationPromptOverride | stub | library pending: Activation prompt text of a reference. Fallout 4 activators use ACTI activate text override; needs per-reference extra data. |
| GetTerminalMenuItemFlags | mapped | `Fusion:JohnnyGuitar.GetTerminalMenuItemFlags({arg0} as Terminal, {arg1})` |
| SetTerminalMenuItemFlags | stub | library pending: Adds / edits / removes terminal menu items (text, note, submenu, flags). Fallout 4 BGSTerminal::menuItems is read by the Get* natives; editing needs BGSLocalizedString allocation and terminal menu refresh. |
| GetLocationName | stub | FO4 equivalent not translated yet (fo4: F4SE ref.GetCurrentLocation().GetName()) |
| GetRegionMapName | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| SetRegionMapName | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| GetRGBColor | mapped | `Fusion:JohnnyGuitar.GetRGBColor({arg0}, {arg1}, {arg2})` |
| GetPlayingEffectShaders | stub | library pending: Array of effect shaders playing on the reference. Needs the ShaderReferenceEffect list of the process manager. |
| GetBookFlags | stub | library pending: Book flags and taught skill. Fallout 4 TESObjectBOOK teaches a perk or spell; needs the BOOK data layout and an AV/perk mapping. |
| SetBookFlags | stub | library pending: Book flags and taught skill. Fallout 4 TESObjectBOOK teaches a perk or spell; needs the BOOK data layout and an AV/perk mapping. |
| GetBookSkill | stub | library pending: Book flags and taught skill. Fallout 4 TESObjectBOOK teaches a perk or spell; needs the BOOK data layout and an AV/perk mapping. |
| SetBookSkill | stub | library pending: Book flags and taught skill. Fallout 4 TESObjectBOOK teaches a perk or spell; needs the BOOK data layout and an AV/perk mapping. |
| SetOnActorValueChangeEventHandler | stub | library pending: Event handler (seen data / challenge complete / perk added or removed / crosshair target change / actor value change / NPC dialogue response / subtitle). Needs a FusionPapyrus engine hook sending a custom Papyrus event; Fallout 4 has no script event for these. |
| RefreshTerminalMenu | stub | library pending: Adds / edits / removes terminal menu items (text, note, submenu, flags). Fallout 4 BGSTerminal::menuItems is read by the Get* natives; editing needs BGSLocalizedString allocation and terminal menu refresh. |
| SetRefEncounterZone | stub | library pending: Encounter zone of a reference / cell / worldspace. Needs ExtraEncounterZone and cell/worldspace fields. |
| GetRefEncounterZone | stub | library pending: Encounter zone of a reference / cell / worldspace. Needs ExtraEncounterZone and cell/worldspace fields. |
| SetCellEncounterZone | stub | library pending: Encounter zone of a reference / cell / worldspace. Needs ExtraEncounterZone and cell/worldspace fields. |
| SetWorldspaceEncounterZone | stub | library pending: Encounter zone of a reference / cell / worldspace. Needs ExtraEncounterZone and cell/worldspace fields. |
| GetWorldspaceEncounterZone | stub | library pending: Encounter zone of a reference / cell / worldspace. Needs ExtraEncounterZone and cell/worldspace fields. |
| UpdateCrosshairPrompt | stub | library pending: Refreshes the crosshair activation prompt. Needs the HUD crosshair update call. |
| GetLightingTemplateTraitNumeric | stub | library pending: Reads / writes interior cell lighting fields (ambient, fog, directional) by FNV trait index. Needs a trait-index map onto Fallout 4's INTERIOR_DATA / BGSLightingTemplate layout. |
| SetLightingTemplateTraitNumeric | stub | library pending: Reads / writes interior cell lighting fields (ambient, fog, directional) by FNV trait index. Needs a trait-index map onto Fallout 4's INTERIOR_DATA / BGSLightingTemplate layout. |
| GetLightingTemplateCell | stub | library pending: Reads / writes interior cell lighting fields (ambient, fog, directional) by FNV trait index. Needs a trait-index map onto Fallout 4's INTERIOR_DATA / BGSLightingTemplate layout. |
| SetLightingTemplateCell | stub | library pending: Reads / writes interior cell lighting fields (ambient, fog, directional) by FNV trait index. Needs a trait-index map onto Fallout 4's INTERIOR_DATA / BGSLightingTemplate layout. |
| RemoveScopeModelPath | mapped | `Fusion:JohnnyGuitar.RemoveScopeModelPath({arg0})` |
| GetNthRegionWeatherType | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| GetNthRegionWeatherChance | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| GetNthRegionWeatherGlobal | stub | library pending: Region weather lists, priorities and map names. Fallout 4 TESRegion keeps the same RDWT data; needs the TESRegionDataWeather / map region-data layouts. |
| PlaySoundFile | stub | library pending: Plays a sound file by path (2D or at a reference). Needs BSAudioManager::BuildSoundDataFromFile and handle tracking. |
| StopSoundFile | stub | library pending: Plays a sound file by path (2D or at a reference). Needs BSAudioManager::BuildSoundDataFromFile and handle tracking. |
| StopSoundLooping | stub | library pending: Stops / fades a sound played by a reference. Fallout 4: Sound.Play returns an instance id; stopping by sound form needs BSAudioManager instance lookup. |
| GetSystemColorAlt | stub | not applicable in Fallout 4: FNV HUD system colours (HUD colour settings); Fallout 4 uses fHUDColor INI / settings. |
| SetCustomReputationChangeIcon | stub | not applicable in Fallout 4: FNV faction reputation icons and titles; Fallout 4 has no reputation forms. |
| SetArmorAltTexture | stub | library pending: Alternate textures (MODS) of a model. Fallout 4 uses material swaps (BGSMaterialSwap); needs TESModel swap access and a texture-set to material-swap mapping. |
| SetWeaponAltTexture | stub | library pending: Alternate textures (MODS) of a model. Fallout 4 uses material swaps (BGSMaterialSwap); needs TESModel swap access and a texture-set to material-swap mapping. |
| ClearWeaponAltTexture | stub | library pending: Alternate textures (MODS) of a model. Fallout 4 uses material swaps (BGSMaterialSwap); needs TESModel swap access and a texture-set to material-swap mapping. |
| ClearArmorAltTexture | mapped | `Fusion:JohnnyGuitar.ClearArmorAltTexture({arg0}, {arg1}, {arg2})` |
| AddNavmeshObstacle | stub | library pending: Marks a reference as a navmesh obstacle. Needs the Fallout 4 obstacle manager. |
| RemoveNavmeshObstacle | stub | library pending: Marks a reference as a navmesh obstacle. Needs the Fallout 4 obstacle manager. |
| RollCredits | stub | not applicable in Fallout 4: Plays the FNV credits. |
| GetFactionFlags | mapped | `Fusion:JohnnyGuitar.GetFactionFlags({arg0})` |
| SetFactionFlags | mapped | `Fusion:JohnnyGuitar.SetFactionFlags({arg0}, {arg1})` |
| GetLandTextureUnderFeet | stub | library pending: Land texture at the actor's position. Needs TESLandTexture lookup from the cell's land data. |
| SetOnProcessLevelChangeEventHandler | stub | not applicable in Fallout 4: FNV engine event (settings menu, AI process level, radio sound attach, menu selection, barter take-back, reputation) with no Fallout 4 counterpart. |
| GetExtraMiscStat | stub | FO4 equivalent not translated yet (fo4: Game.QueryStat(asStat)) |
| ModExtraMiscStat | stub | FO4 equivalent not translated yet (fo4: Game.IncrementStat(asStat, aiAmount)) |
| GetMoonPhase | stub | library pending: Current moon phase. Needs Sky::masser phase (Fallout 4 has one moon). |
| GetFormRecipesAlt | stub | library pending: Recipes that use or produce a form. Fallout 4 recipes are COBJ (constructible objects); needs a COBJ component/product scan. |
| RewardKarmaAlt | stub | not applicable in Fallout 4: FNV karma; Fallout 4 has no karma. |
| GetPackedPlayerFOV | stub | library pending: Camera position / field of view of the player camera. Needs the PlayerCamera node and FOV fields (CommonLibF4 PlayerCamera), returning Float[] for the out variables. |
| DialogResponseAddRelatedTopic | stub | library pending: Dialogue response related topics / override values. Needs TESTopicInfo response data layout. |
| DialogResponseRelatedGetAll | stub | library pending: Dialogue response related topics / override values. Needs TESTopicInfo response data layout. |
| GetPlayerCamFOV | stub | library pending: Camera position / field of view of the player camera. Needs the PlayerCamera node and FOV fields (CommonLibF4 PlayerCamera), returning Float[] for the out variables. |
| ShowBarberMenuEx | stub | not applicable in Fallout 4: FNV barber menu filtered by head part; Fallout 4's looks menu is opened by the barber/surgeon NPC (Game.ShowRaceMenu for full chargen). |
| InitExtraMiscStat | stub | not applicable in Fallout 4: Creates a custom misc statistic; Fallout 4 misc stats are fixed. |
| TriggerScreenSplatterEx | stub | not applicable in Fallout 4: FNV blood splatter overlay. |
| SetViewmodelClipDistance | stub | library pending: First-person near clip distance. Needs the 1st-person camera NiCamera frustum. |
| GetViewmodelClipDistance | stub | library pending: First-person near clip distance. Needs the 1st-person camera NiCamera frustum. |
| SetBlockTransform | stub | library pending: Sets a node's local transform. Needs NiAVObject local transform + UpdateWorldData (needs output-variable / mode mapping). |
| RefAddrxData | stub | not applicable in Fallout 4: Debugging aids for the FNV executable (memory addresses, breakpoint, heap size). |
| AudioMarkerGetController | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| AudioMarkerSetController | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| AudioMarkerGetProperty | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| AudioMarkerSetProperty | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| IsRadioRefPlaying | stub | library pending: Radio references and stations. Fallout 4 radio stations are activators with ExtraRadioData; needs that extra data. |
| TuneRadioRef | stub | library pending: Radio references and stations. Fallout 4 radio stations are activators with ExtraRadioData; needs that extra data. |
| GetAllGameRadios | stub | library pending: Radio references and stations. Fallout 4 radio stations are activators with ExtraRadioData; needs that extra data. |
| GetAvailableRadios | stub | library pending: Radio references and stations. Fallout 4 radio stations are activators with ExtraRadioData; needs that extra data. |
| SetJohnnyOnRadioPostSoundAttachEventHandler | stub | not applicable in Fallout 4: FNV engine event (settings menu, AI process level, radio sound attach, menu selection, barter take-back, reputation) with no Fallout 4 counterpart. |
| AudioMarkerGetCurrent | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| HideItemBarterEx | stub | not applicable in Fallout 4: FNV barter item hiding per vendor. |
| IsItemBarterHiddenEx | stub | not applicable in Fallout 4: FNV barter item hiding per vendor. |
| GetCurrentFurnitureRef | stub | FO4 equivalent not translated yet (fo4: Actor.GetFurnitureReference()) |
| SetCameraShakeNoHUDShudder | mapped | `Game.ShakeCamera(None, {arg0}, {arg1})` |
| GameGetSecondsPassed | stub | library pending: Frame time in seconds. Needs BSTimer delta (Address Library). |
| SetJohnnyOnKeyboardControllerSelectionChangeEventHandler | stub | not applicable in Fallout 4: FNV engine event (settings menu, AI process level, radio sound attach, menu selection, barter take-back, reputation) with no Fallout 4 counterpart. |
| IsBSALoaded | stub | library pending: Whether an archive is loaded. Needs the BSResource archive list (Fallout 4 uses BA2). |
| GetTempIngestibleEffects | stub | library pending: Temporary effects from food and chems on the player. Needs the player's ActiveEffect list filtered by AlchemyItem. |
| PlaySoundFade | stub | library pending: Stops / fades a sound played by a reference. Fallout 4: Sound.Play returns an instance id; stopping by sound form needs BSAudioManager instance lookup. |
| GetPointInNavMesh | stub | library pending: Nearest navmesh point / triangle to a position. Needs Fallout 4 navmesh info map queries. |
| GetNearestNavMeshTriangle | stub | library pending: Nearest navmesh point / triangle to a position. Needs Fallout 4 navmesh info map queries. |
| GetAltTexturesEx | stub | library pending: Alternate textures (MODS) of a model. Fallout 4 uses material swaps (BGSMaterialSwap); needs TESModel swap access and a texture-set to material-swap mapping. |
| HasHealthDamageEffect | stub | library pending: Whether the actor has an active effect damaging health. Needs ActiveEffect list scan. |
| SetAlwaysRun | stub | library pending: Player always-run / auto-move toggles. Needs PlayerControls state fields. |
| SetAutoMove | stub | library pending: Player always-run / auto-move toggles. Needs PlayerControls state fields. |
| SetActorMovementFlags | stub | library pending: Player always-run / auto-move toggles. Needs PlayerControls state fields. |
| PushUIQuestToTop | stub | FO4 equivalent not translated yet (fo4: Quest.SetActive(True)) |
| SetExtraAccuracyPenaltyMult | stub | not applicable in Fallout 4: FNV weapon spread penalty multiplier per weapon; Fallout 4 accuracy comes from aim models. |
| RemoveExtraAccuracyPenaltyMult | stub | not applicable in Fallout 4: FNV weapon spread penalty multiplier per weapon; Fallout 4 accuracy comes from aim models. |
| SetJohnnyOnSleepWaitEventHandler | stub | converter lowering: fo4: RegisterForPlayerSleep / RegisterForPlayerWait + Events OnPlayerSleepStart/Stop, OnPlayerWaitStart/Stop |
| GetExtraAccuracyPenaltyMult | stub | not applicable in Fallout 4: FNV weapon spread penalty multiplier per weapon; Fallout 4 accuracy comes from aim models. |
| SetCustomMapMarker | stub | library pending: The player's custom map marker. Needs PlayerCharacter's custom marker reference and the map menu marker data. |
| ClearCustomMapMarker | stub | library pending: The player's custom map marker. Needs PlayerCharacter's custom marker reference and the map menu marker data. |
| EjectCasing | stub | not applicable in Fallout 4: Spawns an FNV shell casing at a node. |
| GetNoteSpeaker | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| SetNoteSpeaker | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| GetNoteType | mapped | `Fusion:JohnnyGuitar.GetNoteType({arg0} as Holotape)` |
| SetNoteType | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| GetNoteSound | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| SetNoteSound | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| GetNoteTopic | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| SetNoteTopic | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| GetNoteImage | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| SetNoteImage | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| GetNoteQuestList | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| AddNoteQuest | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| RemoveNoteQuest | stub | library pending: Note (NOTE) fields. Fallout 4 notes are holotapes (BGSNote: voice sound, scene, program, terminal; GetNoteType reads the type); needs FNV-to-FO4 field mapping (speaker, topic, image, quests have no counterpart except sound). |
| SetHUDShudderPower | stub | not applicable in Fallout 4: FNV HUD shudder on hits. |
| GetHUDShudderPower | stub | not applicable in Fallout 4: FNV HUD shudder on hits. |
| SetDialogResponseOverrideValues | stub | library pending: Dialogue response related topics / override values. Needs TESTopicInfo response data layout. |
| SetMediaLocationControllerOverride | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| ClearMediaLocationControllerOverride | stub | not applicable in Fallout 4: FNV media sets, audio markers and media location controllers; Fallout 4 music uses music types and acoustic spaces instead. |
| GetCasinoWinnings | stub | not applicable in Fallout 4: FNV casino forms; Fallout 4 has no casinos. |
| SetCasinoWinnings | stub | not applicable in Fallout 4: FNV casino forms; Fallout 4 has no casinos. |
| GetAcousticSpace | stub | library pending: Acoustic space of a reference. Fallout 4 has BGSAcousticSpace; needs the reference's acoustic-space extra data. |
| SetAcousticSpace | stub | library pending: Acoustic space of a reference. Fallout 4 has BGSAcousticSpace; needs the reference's acoustic-space extra data. |
| SetCameraTranslate | stub | library pending: Offsets / rotates the player camera each frame. Needs a camera update hook. |
| SetCameraRotate | stub | library pending: Offsets / rotates the player camera each frame. Needs a camera update hook. |
| PlayHolotape | stub | library pending: Plays a holotape (note) through the Pip-Boy. Needs the Pip-Boy holotape player call. |
| StopHolotape | stub | library pending: Plays a holotape (note) through the Pip-Boy. Needs the Pip-Boy holotape player call. |
| SetOnTakeBackItemEventHandler | stub | not applicable in Fallout 4: FNV engine event (settings menu, AI process level, radio sound attach, menu selection, barter take-back, reputation) with no Fallout 4 counterpart. |
| GetCasinoDeckTexture | stub | not applicable in Fallout 4: FNV casino forms; Fallout 4 has no casinos. |
| SetCasinoDeckTexture | stub | not applicable in Fallout 4: FNV casino forms; Fallout 4 has no casinos. |
| GetCasinoChip | stub | not applicable in Fallout 4: FNV casino forms; Fallout 4 has no casinos. |
| SetCasinoChip | stub | not applicable in Fallout 4: FNV casino forms; Fallout 4 has no casinos. |
| GetCustomMapMarkerIcon | stub | library pending: The player's custom map marker. Needs PlayerCharacter's custom marker reference and the map menu marker data. |
| GetSleepWaitMenuState | stub | library pending: State of the sleep/wait menu. Needs the SleepWaitMenu instance. |
| SetOnNPCResponseEventHandler | stub | library pending: Event handler (seen data / challenge complete / perk added or removed / crosshair target change / actor value change / NPC dialogue response / subtitle). Needs a FusionPapyrus engine hook sending a custom Papyrus event; Fallout 4 has no script event for these. |
| PlaySoundFromPath | stub | library pending: Plays a sound file by path (2D or at a reference). Needs BSAudioManager::BuildSoundDataFromFile and handle tracking. |
| PlaySound3DFromPath | stub | library pending: Plays a sound file by path (2D or at a reference). Needs BSAudioManager::BuildSoundDataFromFile and handle tracking. |
| StopSoundFromPath | stub | library pending: Plays a sound file by path (2D or at a reference). Needs BSAudioManager::BuildSoundDataFromFile and handle tracking. |
| StopSound3DFromPath | stub | library pending: Plays a sound file by path (2D or at a reference). Needs BSAudioManager::BuildSoundDataFromFile and handle tracking. |
| IsSoundPlayingFromPath | stub | library pending: Plays a sound file by path (2D or at a reference). Needs BSAudioManager::BuildSoundDataFromFile and handle tracking. |
| SetOnGeneralSubtitleEventHandler | stub | library pending: Event handler (seen data / challenge complete / perk added or removed / crosshair target change / actor value change / NPC dialogue response / subtitle). Needs a FusionPapyrus engine hook sending a custom Papyrus event; Fallout 4 has no script event for these. |
| PathToRef | stub | FO4 equivalent not translated yet (fo4: Actor.PathToReference(akTarget, 1.0)) |
| SetOnReputationChangeEventHandler | stub | not applicable in Fallout 4: FNV engine event (settings menu, AI process level, radio sound attach, menu selection, barter take-back, reputation) with no Fallout 4 counterpart. |
| IsNiSequenceActive | stub | library pending: Whether a NiControllerSequence plays on the reference's 3D. Needs NiControllerManager lookup on the loaded 3D. |
| GetHotkeySlot | stub | library pending: Favorites slot of an item. Needs the player's favorites (FavoritesManager). |
| SetOnNPCActorValueChangeEventHandler | stub | library pending: Event handler (seen data / challenge complete / perk added or removed / crosshair target change / actor value change / NPC dialogue response / subtitle). Needs a FusionPapyrus engine hook sending a custom Papyrus event; Fallout 4 has no script event for these. |
| GetGrenadeHoldTime | stub | library pending: How long the player has been holding a throw. Needs the player's throw charge state. |
| RemoveHighlightedRef | stub | not applicable in Fallout 4: FNV VATS body-part / target highlighting. |
| GetSaidOnce | stub | library pending: "Say once" state of a dialogue response. Needs TESTopicInfo flags and the said-once save data. |
| SetSaidOnce | stub | library pending: "Say once" state of a dialogue response. Needs TESTopicInfo flags and the said-once save data. |
| GetTopicInfo | stub | library pending: Topic infos of a topic / topic of an info. Needs TESTopic info array layout. |
| IsMenuPaused | stub | FO4 equivalent not translated yet (fo4: Utility.IsInMenuMode()) |
| IsInDialogueWithPlayer | stub | library pending: Whether the actor talks with the player. Needs MenuTopicManager current speaker. |
| SetHUDVisibilityOverride | stub | not applicable in Fallout 4: FNV HUD element visibility flags; Fallout 4 HUD visibility is per InputEnableLayer / HUDFramework. |
| GetHUDVisibilityOverride | stub | not applicable in Fallout 4: FNV HUD element visibility flags; Fallout 4 HUD visibility is per InputEnableLayer / HUDFramework. |
| UpdateRepairMenu | stub | not applicable in Fallout 4: FNV repair menu; Fallout 4 items have no condition. |
| GetWeaponsForMod | stub | not applicable in Fallout 4: FNV weapon mod item to weapons; Fallout 4 mods are OMODs (ObjectMod.GetLooseMod). |
| GetMineArmedEx | stub | not applicable in Fallout 4: FNV mine arm state; Fallout 4 mines use their own activator states. |
| SetMusicTypePath | stub | library pending: Music type file path and attenuation. Fallout 4 BGSMusicType holds tracks, not one path; needs a per-track mapping. |
| GetParentTopic | stub | library pending: Topic infos of a topic / topic of an info. Needs TESTopic info array layout. |
| GetCameraShotTraitNumeric | stub | library pending: Camera shot (CAMS) fields. Needs BGSCameraShot layout. |
| SetCameraShotTraitNumeric | stub | library pending: Camera shot (CAMS) fields. Needs BGSCameraShot layout. |
| GetCameraShotFlags | stub | library pending: Camera shot (CAMS) fields. Needs BGSCameraShot layout. |
| SetCameraShotFlags | stub | library pending: Camera shot (CAMS) fields. Needs BGSCameraShot layout. |
| GetCameraShotPath | stub | library pending: Camera shot (CAMS) fields. Needs BGSCameraShot layout. |
| SetCameraShotPath | stub | library pending: Camera shot (CAMS) fields. Needs BGSCameraShot layout. |
| GetCameraShotImageSpaceModifier | stub | library pending: Camera shot (CAMS) fields. Needs BGSCameraShot layout. |
| SetCameraShotImageSpaceModifier | stub | library pending: Camera shot (CAMS) fields. Needs BGSCameraShot layout. |
| SetAlphaPropertyValue | stub | not applicable in Fallout 4: NiAlphaProperty / NiStencilProperty / FNV shader property flags on a node; Fallout 4 uses BSLightingShaderProperty materials with no stencil property. |
| GetAlphaPropertyValue | stub | not applicable in Fallout 4: NiAlphaProperty / NiStencilProperty / FNV shader property flags on a node; Fallout 4 uses BSLightingShaderProperty materials with no stencil property. |
| SetStencilPropertyValue | stub | not applicable in Fallout 4: NiAlphaProperty / NiStencilProperty / FNV shader property flags on a node; Fallout 4 uses BSLightingShaderProperty materials with no stencil property. |
| GetStencilPropertyValue | stub | not applicable in Fallout 4: NiAlphaProperty / NiStencilProperty / FNV shader property flags on a node; Fallout 4 uses BSLightingShaderProperty materials with no stencil property. |
| PathToPoint | stub | library pending: Makes the actor walk to a point. Needs a temporary marker + PathToReference, or the AI travel package API. |
| GetYieldTimer | stub | library pending: Actor yield (surrender) timer. Needs combat yield state in the actor process. |
| SetYieldTimer | stub | library pending: Actor yield (surrender) timer. Needs combat yield state in the actor process. |
| SetSwitchNodeIndex | stub | library pending: Active child of a NiSwitchNode. Needs NiSwitchNode index field on the loaded 3D. |
| GetSwitchNodeIndex | stub | library pending: Active child of a NiSwitchNode. Needs NiSwitchNode index field on the loaded 3D. |
| SetNiLODLevel | stub | not applicable in Fallout 4: FNV NiLODNode level; Fallout 4 meshes use BSLODTriShape / LOD settings. |
| GetNiLODLevel | stub | not applicable in Fallout 4: FNV NiLODNode level; Fallout 4 meshes use BSLODTriShape / LOD settings. |
| SetWeaponScopeUIModel | stub | not applicable in Fallout 4: FNV scope overlay model; Fallout 4 scopes are 3D weapon parts with ScopeMenu. |
| ToggleWeaponScopeUIModel | stub | not applicable in Fallout 4: FNV scope overlay model; Fallout 4 scopes are 3D weapon parts with ScopeMenu. |
| ClearWeaponScopeUIModel | stub | not applicable in Fallout 4: FNV scope overlay model; Fallout 4 scopes are 3D weapon parts with ScopeMenu. |
| UpdateScenegraph | stub | library pending: Updates a node's world data / reads its bound (centre, radius). Needs NiAVObject::Update and worldBound. |
| GetNiBound | stub | library pending: Updates a node's world data / reads its bound (centre, radius). Needs NiAVObject::Update and worldBound. |
| CallPerRef | stub | converter lowering: fo4: ObjectReference.FindAllReferencesOfType / FindAllReferencesWithKeyword + While over the result calling the UDF |
| CallPerRefEx | stub | converter lowering: fo4: ObjectReference.FindAllReferencesOfType / FindAllReferencesWithKeyword + While over the result calling the UDF |
| CallPerMobileObject | stub | converter lowering: fo4: ObjectReference.FindAllReferencesOfType / FindAllReferencesWithKeyword + While over the result calling the UDF |
| CallPerMobileObjectEx | stub | converter lowering: fo4: ObjectReference.FindAllReferencesOfType / FindAllReferencesWithKeyword + While over the result calling the UDF |
| Update3DAlt | stub | FO4 equivalent not translated yet (fo4: F4SE Actor.QueueUpdate(True)) |
| SetNiPSysModifierValue | stub | library pending: Particle system modifier values. Needs NiParticleSystem modifier layouts in Fallout 4 NIFs. |
| GetNiPSysModifierValue | stub | library pending: Particle system modifier values. Needs NiParticleSystem modifier layouts in Fallout 4 NIFs. |
| ar_Shuffle | mapped | `Fusion:JohnnyGuitar.ar_Shuffle({arg0})` |
| GetRecipeCategoryFlags | stub | not applicable in Fallout 4: FNV recipe category flags; Fallout 4 COBJ uses keywords for categories. |
| GetCurrentSkyColor | stub | library pending: Current sky colour component (out r, g, b). Needs Sky colour fields; would return Float[3]. |
| RemapLand | stub | not applicable in Fallout 4: Re-points LAND records to another worldspace/cell at load (an engine edit for FNV landscape mods). |
| SetParticleEmitterSpawnRate | stub | library pending: Particle system modifier values. Needs NiParticleSystem modifier layouts in Fallout 4 NIFs. |
| GetParticleEmitterSpawnRate | stub | library pending: Particle system modifier values. Needs NiParticleSystem modifier layouts in Fallout 4 NIFs. |
| GetItemEffectString | stub | not applicable in Fallout 4: FNV Pip-Boy effect summary text. |
| ApplyModelTextureSwap | stub | library pending: Alternate textures (MODS) of a model. Fallout 4 uses material swaps (BGSMaterialSwap); needs TESModel swap access and a texture-set to material-swap mapping. |
| StopIdleLoop | stub | library pending: Ends a looping idle. Needs the actor's animation graph event (Fallout 4 idles stop with "IdleStop" / PlayIdleAction). |
| SetIKState | stub | not applicable in Fallout 4: FNV foot IK toggles; Fallout 4 IK lives in behaviour graphs. |
| GetIKState | stub | not applicable in Fallout 4: FNV foot IK toggles; Fallout 4 IK lives in behaviour graphs. |
| IsCarryable | stub | not applicable in Fallout 4: FNV carryable flag (non-inventory pick-up); Fallout 4 has no carry objects. |
| PickIdleEx | stub | library pending: Re-picks the actor's idle for a target. Needs the idle selection call (Address Library). |
| GetUsedItemHeight | stub | not applicable in Fallout 4: FNV furniture used-item height. |
| GetMenuItemListIndex | stub | not applicable in Fallout 4: FNV menu list selection; Fallout 4 menus are Scaleform (use F4SE UI.Invoke). |
| SelectMenuItemListIndex | stub | not applicable in Fallout 4: FNV menu list selection; Fallout 4 menus are Scaleform (use F4SE UI.Invoke). |
| StopNiSequence | stub | library pending: Whether a NiControllerSequence plays on the reference's 3D. Needs NiControllerManager lookup on the loaded 3D. |
| GetPCInRootWorldspace | mapped | `Fusion:JohnnyGuitar.GetPCInRootWorldspace({arg0} as WorldSpace)` |
| GetPCRootWorldspace | mapped | `Fusion:JohnnyGuitar.GetPCRootWorldspace()` |
| GetAltTextures | stub | library pending: Alternate textures (MODS) of a model. Fallout 4 uses material swaps (BGSMaterialSwap); needs TESModel swap access and a texture-set to material-swap mapping. |
| SetAltTexture | stub | library pending: Alternate textures (MODS) of a model. Fallout 4 uses material swaps (BGSMaterialSwap); needs TESModel swap access and a texture-set to material-swap mapping. |
| ClearAltTexture | stub | library pending: Alternate textures (MODS) of a model. Fallout 4 uses material swaps (BGSMaterialSwap); needs TESModel swap access and a texture-set to material-swap mapping. |
| SetNiLightValue | stub | library pending: NiLight fields on a node. Needs Fallout 4 BSLight / NiLight layout on the loaded 3D. |
| GetNiLightValue | stub | library pending: NiLight fields on a node. Needs Fallout 4 BSLight / NiLight layout on the loaded 3D. |
| SetNiLightColor | stub | library pending: NiLight fields on a node. Needs Fallout 4 BSLight / NiLight layout on the loaded 3D. |
| GetNiLightColor | stub | library pending: NiLight fields on a node. Needs Fallout 4 BSLight / NiLight layout on the loaded 3D. |
| ReloadEquippedModelsAlt | stub | FO4 equivalent not translated yet (fo4: F4SE Actor.QueueUpdate(True)) |
| ar_IsFormInList | mapped | `Fusion:JohnnyGuitar.ar_IsFormInList({arg0}, {arg1} as FormList, {arg2})` |
| GetExternalEmittanceSource | stub | library pending: External emittance (region/light) of a base form. Needs TESObjectLIGH / base emittance field. |
| SetExternalEmittanceSource | stub | library pending: External emittance (region/light) of a base form. Needs TESObjectLIGH / base emittance field. |
| GetProjectileMuzzleFlashLight | stub | library pending: Muzzle flash light of a projectile. Needs BGSProjectile muzzle flash light field. |
| SetProjectileMuzzleFlashLight | stub | library pending: Muzzle flash light of a projectile. Needs BGSProjectile muzzle flash light field. |
| SetShaderPropertyFlag | stub | not applicable in Fallout 4: NiAlphaProperty / NiStencilProperty / FNV shader property flags on a node; Fallout 4 uses BSLightingShaderProperty materials with no stencil property. |
| GetShaderPropertyFlag | stub | not applicable in Fallout 4: NiAlphaProperty / NiStencilProperty / FNV shader property flags on a node; Fallout 4 uses BSLightingShaderProperty materials with no stencil property. |
| GetCustomReputationChangeIcon | stub | not applicable in Fallout 4: FNV faction reputation icons and titles; Fallout 4 has no reputation forms. |
| GetReputationTitle | stub | not applicable in Fallout 4: FNV faction reputation icons and titles; Fallout 4 has no reputation forms. |
| GetReputationIcon | stub | not applicable in Fallout 4: FNV faction reputation icons and titles; Fallout 4 has no reputation forms. |
| GetReputationFormIcon | stub | not applicable in Fallout 4: FNV faction reputation icons and titles; Fallout 4 has no reputation forms. |
| SetReputationFormIcon | stub | not applicable in Fallout 4: FNV faction reputation icons and titles; Fallout 4 has no reputation forms. |
| ToggleAddonNodes | stub | library pending: Add-on nodes (ADDN). Needs BGSAddonNode layout and the reference's 3D add-on nodes. |
| GetAddonNodeIndex | stub | library pending: Add-on nodes (ADDN). Needs BGSAddonNode layout and the reference's 3D add-on nodes. |
| GetAddonNodeSound | stub | library pending: Add-on nodes (ADDN). Needs BGSAddonNode layout and the reference's 3D add-on nodes. |
| SetAddonNodeSound | stub | library pending: Add-on nodes (ADDN). Needs BGSAddonNode layout and the reference's 3D add-on nodes. |

## SUP commands

| Command | Status | Target / reason |
|---|---|---|
| SetHUDVisibilityFlags | stub | not applicable in Fallout 4: FNV HUD element visibility flags (HUDMainMenu tiles); Fallout 4's HUD is Scaleform, hidden per element by HUDFramework or InputEnableLayer. |
| GetHUDVisibilityFlags | stub | not applicable in Fallout 4: FNV HUD element visibility flags (HUDMainMenu tiles); Fallout 4's HUD is Scaleform, hidden per element by HUDFramework or InputEnableLayer. |
| DumpTileInfo | stub | not applicable in Fallout 4: FNV menu tile system (Tile traits, gradual float transitions); Fallout 4 menus are Scaleform movies (F4SE UI.Get/Set/Invoke on their display objects). |
| DumpTileInfoAll | stub | not applicable in Fallout 4: FNV menu tile system (Tile traits, gradual float transitions); Fallout 4 menus are Scaleform movies (F4SE UI.Get/Set/Invoke on their display objects). |
| GetScreenTrait | stub | not applicable in Fallout 4: FNV screen / font tile traits (resolution, font metrics) of the tile system. |
| GetCalculatedPos | stub | returns Float[]: the command writes the results into named script variables |
| GetCursorTrait | stub | not applicable in Fallout 4: FNV cursor tile (position, visibility, gradual moves); Fallout 4's cursor belongs to Scaleform menus. |
| SetCursorTrait | stub | not applicable in Fallout 4: FNV cursor tile (position, visibility, gradual moves); Fallout 4's cursor belongs to Scaleform menus. |
| GetSUPVersion | mapped | `Fusion:SUP.GetSUPVersion()` |
| SetCursorTraitGradual | stub | not applicable in Fallout 4: FNV cursor tile (position, visibility, gradual moves); Fallout 4's cursor belongs to Scaleform menus. |
| GetFileSize | mapped | `Fusion:SUP.GetFileSize({arg0})` |
| GetLoadedSaveSize | stub | library pending: Size / name of the last loaded or saved game. Needs F4SE save/load messages (kMessage_PreLoadGame / PostSaveGame carry the save name) and the save folder path. |
| GetSavedSaveSize | stub | library pending: Size / name of the last loaded or saved game. Needs F4SE save/load messages (kMessage_PreLoadGame / PostSaveGame carry the save name) and the save folder path. |
| GetSaveName | stub | library pending: Size / name of the last loaded or saved game. Needs F4SE save/load messages (kMessage_PreLoadGame / PostSaveGame carry the save name) and the save folder path. |
| RoundAlt | mapped | `Fusion:SUP.RoundAlt({arg0}, {arg1}, {arg2})` |
| Round | mapped | `Fusion:SUP.Round({arg0})` |
| MarkScriptOnLoad | stub | converter lowering: fo4: RegisterForRemoteEvent(Game.GetPlayer(), "OnPlayerLoadGame") + a script flag reset in that event |
| IsScriptMarkedOnLoad | stub | converter lowering: fo4: RegisterForRemoteEvent(Game.GetPlayer(), "OnPlayerLoadGame") + a script flag reset in that event |
| GetNearCells | stub | library pending: Array of the cells around the player (grid radius). Needs the TES grid cell array. |
| DumpTileInfoToArray | stub | not applicable in Fallout 4: FNV menu tile system (Tile traits, gradual float transitions); Fallout 4 menus are Scaleform movies (F4SE UI.Get/Set/Invoke on their display objects). |
| GetNearMapMarkers | stub | library pending: Array of map markers within a distance. Needs the map marker list (MapMarker references in the worldspace). |
| GetPCTrait | stub | library pending: Player traits by index (e.g. caught pickpocketing, crosshair state). Needs a per-index mapping onto PlayerCharacter fields. |
| SUPTest | stub | not applicable in Fallout 4: SUP development / undocumented test commands. |
| GetTFCAngleEx | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| SetTFCAngleEx | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| GetTFCRotEx | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| SetTFCRotEx | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| SetTFCPosEx | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| GetTFCPosEx | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| GetTFCPos | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| SetTFCPos | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| GetTFCAngle | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| SetTFCAngle | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| GetTFCRot | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| SetTFCRot | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| GetHeadingAngleAlt | mapped | `Fusion:SUP.GetHeadingAngleAlt({arg0}, {arg1}, {arg2}, {arg3})` |
| GetHeadingAngleBetweenPoints | mapped | `Fusion:SUP.GetHeadingAngleBetweenPoints({arg0}, {arg1}, {arg2}, {arg3}, {arg4})` |
| GetCalculatedAngleZForTFCCamera | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| GetCalculatedAngleXForTFCCamera | stub | library pending: Free camera (tfc) position and rotation. Fallout 4 has the same free camera; needs PlayerCamera's FreeCameraState translation/rotation fields (Get*Ex out variables would return Float[]). |
| IsNumberNAN | mapped | `Fusion:SUP.IsNumberNAN({arg0})` |
| GetDistanceBetweenPoints | mapped | `Fusion:SUP.GetDistanceBetweenPoints({arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5})` |
| GetCalculatedPosFrame | stub | returns Float[]: the command writes the results into named script variables |
| GetCalculatedPosAlt | stub | returns Float[]: the command writes the results into named script variables |
| CaptureScreenshot | stub | library pending: Saves the frame (or a region) to an image file / deletes it. Needs the D3D11 back buffer copy (Fallout 4 "screenshot" console path) and a path policy under the game folder. |
| DeleteScreenshot | stub | library pending: Saves the frame (or a region) to an image file / deletes it. Needs the D3D11 back buffer copy (Fallout 4 "screenshot" console path) and a path policy under the game folder. |
| ReadINIFloatFromFile | mapped | `Fusion:SUP.ReadINIFloatFromFile({arg0}, {arg1}, {arg2})` |
| ReadINIFloatFromFileAlt | mapped | `Fusion:SUP.ReadINIFloatFromFileAlt({arg0}, {arg1}, {arg2})` |
| ReadINIStringFromFile | mapped | `Fusion:SUP.ReadINIStringFromFile({arg0}, {arg1}, {arg2})` |
| CaptureScreenshotAlt | stub | library pending: Saves the frame (or a region) to an image file / deletes it. Needs the D3D11 back buffer copy (Fallout 4 "screenshot" console path) and a path policy under the game folder. |
| Ar_SetFloatsFrom | stub | returns Float[]: the command writes the results into named script variables |
| ReadINISectionsFromFile | mapped | `Fusion:SUP.ReadINISectionsFromFile({arg0})` |
| ReadINISectionKeysFromFile | mapped | `Fusion:SUP.ReadINISectionKeysFromFile({arg0}, {arg1})` |
| GetMousePosition | stub | returns Float[]: the command writes the results into named script variables |
| FakeMouseMovement | stub | library pending: Moves the menu cursor by an offset. Needs the Scaleform menu cursor (MenuCursor) position. |
| GetGrenadeTimeHeld | stub | library pending: How long the player has been holding a throw (same as JohnnyGuitar GetGrenadeHoldTime). Needs the player's throw charge state. |
| IsPlayerOverencumbered | stub | library pending: Whether the player carries more than the carry weight. Needs the player's inventory weight (Actor::GetInventoryWeight) against the CarryWeight actor value. |
| SetCaughtPCPickpocketting | stub | not applicable in Fallout 4: FNV pickpocket-caught state of an NPC. |
| KillAllAlt | stub | library pending: Kills every loaded actor except the player and teammates (SUP filters). Needs the high-process actor loop (as in FindClosestActor) + Actor.Kill. |
| LunetteCMD | stub | not applicable in Fallout 4: SUP development / undocumented test commands. |
| FindClosestActorFromRef | mapped | `Fusion:SUP.FindClosestActorFromRef({self}, {arg0}, {arg1}, {arg2})` |
| FindClosestActor | mapped | `Fusion:SUP.FindClosestActor({arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5})` |
| FindRandomActorFromRef | mapped | `Fusion:SUP.FindRandomActorFromRef({self}, {arg0}, {arg1}, {arg2})` |
| FindRandomActor | mapped | `Fusion:SUP.FindRandomActor({arg0}, {arg1}, {arg2}, {arg3}, {arg4}, {arg5})` |
| Ar_GetRandomKey | mapped | `Fusion:SUP.Ar_GetRandomKey({arg0})` |
| Ar_GetRandomKeyMap | mapped | `Fusion:SUP.Ar_GetRandomKeyMap({arg0})` |
| Ar_HasInvalidRefs | mapped | `Fusion:SUP.Ar_HasInvalidRefs({arg0}, {arg1})` |
| GetUIValueType | stub | not applicable in Fallout 4: FNV menu tile system (Tile traits, gradual float transitions); Fallout 4 menus are Scaleform movies (F4SE UI.Get/Set/Invoke on their display objects). |
| IsProgramRunning | mapped | `Fusion:SUP.IsProgramRunning({arg0})` |
| GetFileTime | mapped | `Fusion:SUP.GetFileTime({arg0}, {arg1})` |
| GetFileTimeSTR | mapped | `Fusion:SUP.GetFileTimeSTR({arg0}, {arg1}, {arg2})` |
| StringToClipboard | mapped | `Fusion:SUP.StringToClipboard({arg0})` |
| ClipboardToString | mapped | `Fusion:SUP.ClipboardToString()` |
| GetFontTrait | stub | not applicable in Fallout 4: FNV screen / font tile traits (resolution, font metrics) of the tile system. |
| DebugTextCreate | stub | library pending: Named on-screen text labels. Needs a HUD widget (HUDFramework or the FusionFramework UI) showing named text at a screen position. |
| DebugTextExists | stub | library pending: Named on-screen text labels. Needs a HUD widget (HUDFramework or the FusionFramework UI) showing named text at a screen position. |
| DebugTextSetString | stub | library pending: Named on-screen text labels. Needs a HUD widget (HUDFramework or the FusionFramework UI) showing named text at a screen position. |
| DebugTextDestroy | stub | library pending: Named on-screen text labels. Needs a HUD widget (HUDFramework or the FusionFramework UI) showing named text at a screen position. |
| DebugTextSetPos | stub | library pending: Named on-screen text labels. Needs a HUD widget (HUDFramework or the FusionFramework UI) showing named text at a screen position. |
| HudBarCreate | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarDestroy | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarGetBarTrait | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarExists | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetAutoPos | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetValueScriptVar | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetValueFloat | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetValuePercentage | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetValueMax | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetTextString | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetPos | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetVisible | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetTexture | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetSize | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetBarTrait | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetMeterTrait | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| CallFunctionNextFrame | stub | converter lowering: fo4: StartTimer(0.0) + Event OnTimer calling the UDF (or CallFunctionNoWait) |
| HudBarSetValueUDF | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarShowBar | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarGetAllBars | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarGetElementUIPath | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetAlpha | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarDestroyAllBars | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetColor | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetSystemColor | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetTextTrait | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetSizeAlt | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetDepth | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetZoom | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetItem | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetRotation | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetFormList | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarGetDebugInfo | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarGetDebugInfoAll | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| HudBarSetIndent | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| DumpLoadOrder | mapped | `Fusion:SUP.DumpLoadOrder()` |
| GetModTraitSTR | mapped | `Fusion:SUP.GetModTraitSTR({arg0}, {arg1})` |
| HudBarGetVisible | stub | library pending: SUP HUD bars: named meters with icon, text and value built from FNV menu tiles. Needs a HUD widget backend (HUDFramework or the FusionFramework UI meter) keyed by bar name; the script API maps 1:1 once that exists. |
| GetCurrentQuestObjectiveTeleportLinksAlt | stub | library pending: Array of the teleport doors on the way to the active objectives' targets. Needs the player's quest target pathing data. |
| TopicInfoSetSaidOnce | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| TopicInfoAddChoice | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| TopicInfoHasChoice | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| TopicInfoGetChoiceCount | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| TopicInfoGetAllChoices | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| TopicInfoSetPrompt | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| TopicSetPriority | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| TopicSetFlags | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| TopicGetType | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| TopicGetAllTopicInfos | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| GetUIElementType | stub | not applicable in Fallout 4: FNV menu tile system (Tile traits, gradual float transitions); Fallout 4 menus are Scaleform movies (F4SE UI.Get/Set/Invoke on their display objects). |
| SetUIFloatMultiple | stub | not applicable in Fallout 4: FNV menu tile system (Tile traits, gradual float transitions); Fallout 4 menus are Scaleform movies (F4SE UI.Get/Set/Invoke on their display objects). |
| GetUIFloatGradualActiveForTileTrait | stub | not applicable in Fallout 4: FNV menu tile system (Tile traits, gradual float transitions); Fallout 4 menus are Scaleform movies (F4SE UI.Get/Set/Invoke on their display objects). |
| GetUIFloatGradualActiveForTile | stub | not applicable in Fallout 4: FNV menu tile system (Tile traits, gradual float transitions); Fallout 4 menus are Scaleform movies (F4SE UI.Get/Set/Invoke on their display objects). |
| GetUIFloatGradualTimer | stub | not applicable in Fallout 4: FNV menu tile system (Tile traits, gradual float transitions); Fallout 4 menus are Scaleform movies (F4SE UI.Get/Set/Invoke on their display objects). |
| GetUIFloatGradualMode | stub | not applicable in Fallout 4: FNV menu tile system (Tile traits, gradual float transitions); Fallout 4 menus are Scaleform movies (F4SE UI.Get/Set/Invoke on their display objects). |
| GetNifBlockTranslationToVars | stub | library pending: Node translation / vertex data of the reference's loaded 3D. Needs NiAVObject lookup (as Fusion:JohnnyGuitar Get3DDistanceToNiNode) and BSTriShape vertex access. |
| ExcelWriteFloat | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelWriteString | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelReadFloat | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelReadString | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelGetWorkSheetCount | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelGetRowCount | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelGetColCount | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelSetSheetName | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelGetCellValueType | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelEraseCell | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelEraseSheet | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| GetMouseMovement | stub | library pending: Mouse delta / wheel since the last frame. Needs the input event sink (BSInputEventQueue mouse events) accumulating per frame; out x, y would return Float[]. |
| GetMouseWheelMovement | stub | library pending: Mouse delta / wheel since the last frame. Needs the input event sink (BSInputEventQueue mouse events) accumulating per frame; out x, y would return Float[]. |
| DebugTextSetZoom | stub | library pending: Named on-screen text labels. Needs a HUD widget (HUDFramework or the FusionFramework UI) showing named text at a screen position. |
| GetNifBlockNumVerticles | stub | library pending: Node translation / vertex data of the reference's loaded 3D. Needs NiAVObject lookup (as Fusion:JohnnyGuitar Get3DDistanceToNiNode) and BSTriShape vertex access. |
| CompareNifBlocks | stub | library pending: Node translation / vertex data of the reference's loaded 3D. Needs NiAVObject lookup (as Fusion:JohnnyGuitar Get3DDistanceToNiNode) and BSTriShape vertex access. |
| NifBlockInterpolateScale | stub | library pending: Animates a node's scale / rotation / translation over time and raises an event when done. Needs a per-frame update hook moving NiAVObject local transforms plus a custom Papyrus event. |
| NifBlockInterpolateRotation | stub | library pending: Animates a node's scale / rotation / translation over time and raises an event when done. Needs a per-frame update hook moving NiAVObject local transforms plus a custom Papyrus event. |
| NifBlockInterpolateTranslation | stub | library pending: Animates a node's scale / rotation / translation over time and raises an event when done. Needs a per-frame update hook moving NiAVObject local transforms plus a custom Papyrus event. |
| IsNifBlockInterpolated | stub | library pending: Animates a node's scale / rotation / translation over time and raises an event when done. Needs a per-frame update hook moving NiAVObject local transforms plus a custom Papyrus event. |
| NifBlockInterpolateStop | stub | library pending: Animates a node's scale / rotation / translation over time and raises an event when done. Needs a per-frame update hook moving NiAVObject local transforms plus a custom Papyrus event. |
| NifBlockInterpolateSetTrait | stub | library pending: Animates a node's scale / rotation / translation over time and raises an event when done. Needs a per-frame update hook moving NiAVObject local transforms plus a custom Papyrus event. |
| SetSUPOnInterpolateFinishEvent | stub | library pending: Animates a node's scale / rotation / translation over time and raises an event when done. Needs a per-frame update hook moving NiAVObject local transforms plus a custom Papyrus event. |
| RemoveSUPOnInterpolateFinishEvent | stub | library pending: Animates a node's scale / rotation / translation over time and raises an event when done. Needs a per-frame update hook moving NiAVObject local transforms plus a custom Papyrus event. |
| SetBobbyPinHealth | stub | not applicable in Fallout 4: FNV lockpick minigame (bobby pin health, pin angle); Fallout 4's lockpick menu differs and has no such values exposed. |
| GetLockPickMenuValue | stub | not applicable in Fallout 4: FNV lockpick minigame (bobby pin health, pin angle); Fallout 4's lockpick menu differs and has no such values exposed. |
| TopicInfoReplaceChoice | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| ExcelArrayToFile | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| ExcelArrayFromFile | stub | library pending: Reads / writes .xls (BIFF8) workbooks. Needs an .xls codec; Fusion:Json (JSON/TOML under Data) already covers script data files. |
| TopicInfoSetFlagsHigh | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| TopicInfoSetFlagsLow | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |
| SUPGetConditionVarFloat | stub | not applicable in Fallout 4: Undocumented SUP condition helper. |
| NifBlockGetVerticles | stub | library pending: Node translation / vertex data of the reference's loaded 3D. Needs NiAVObject lookup (as Fusion:JohnnyGuitar Get3DDistanceToNiNode) and BSTriShape vertex access. |
| TopicReplaceTopicInfo | stub | library pending: Dialogue topic / topic info fields (said once, choices, prompt, priority, flags, infos). Fallout 4 TESTopic / TESTopicInfo exist but dialogue is scene-driven (player dialogue choices live in scenes); needs their layouts and a choice-to-scene mapping. |

## AnhNVSE commands

Opcode base 0x3600 (0x3600-0x362D); `Fusion:Anh` (Anh.psc, AnhSupport.psc, src/Anh.cpp). GetQuestCompletedAlt is also a
condition function (CTDA 9732), converted to GetQuestCompleted.

| Command | Status | Target / reason |
|---|---|---|
| DegToRad | mapped | `Fusion:Anh.DegToRad({arg0})` |
| RadToDeg | mapped | `Fusion:Anh.RadToDeg({arg0})` |
| ScancodeToChar | mapped | `Fusion:Anh.ScancodeToChar({arg0})` |
| GetAngleQuadrant | mapped | `Fusion:Anh.GetAngleQuadrant({arg0})` |
| GetQuestCompletedAlt | mapped | `Fusion:Anh.GetQuestCompletedAlt({arg0})` |
| Sinh | mapped | `Fusion:NVSE.Sinh({arg0})` |
| Cosh | mapped | `Fusion:NVSE.Cosh({arg0})` |
| Tanh | mapped | `Fusion:NVSE.Tanh({arg0})` |
| SetWeaponAnimJamTime | dropped | Fallout 4 weapons never jam: no jam animation or jam time exists in WEAP or its instance data (TESObjectWEAP::InstanceData / RangedData in CommonLibF4). |
| SetWeaponAnimReloadTime | mapped | `Fusion:Anh.SetWeaponAnimReloadTime({arg0}, {arg1})` |
| SetWeaponAnimShotsPerSec | mapped | `Fusion:Anh.SetWeaponAnimShotsPerSec({arg0}, {arg1})` |
| SetWeaponFireDelayMin | dropped | FNV's semi-automatic fire delay min / max applies to NPCs only; Fallout 4 has one attack delay (InstanceData.attackDelaySec) that also paces the player's shots, and no NPC-only min / max field in WEAP or its ranged data (CommonLibF4). |
| SetWeaponFireDelayMax | dropped | FNV's semi-automatic fire delay min / max applies to NPCs only; Fallout 4 has one attack delay (InstanceData.attackDelaySec) that also paces the player's shots, and no NPC-only min / max field in WEAP or its ranged data (CommonLibF4). |
| SetWeaponRumbleDuration | mapped | `Fusion:Anh.SetWeaponRumbleDuration({arg0}, {arg1})` |
| SetWeaponRumbleRightMotor | mapped | `Fusion:Anh.SetWeaponRumbleRightMotor({arg0}, {arg1})` |
| SetWeaponRumbleLeftMotor | mapped | `Fusion:Anh.SetWeaponRumbleLeftMotor({arg0}, {arg1})` |
| SetWeaponRumbleWavelength | mapped | `Fusion:Anh.SetWeaponRumbleWavelength({arg0}, {arg1})` |
| V3NormalizeAlt | mapped | `Fusion:Anh.V3NormalizeAlt({arg0})` |
| V3CrossproductAlt | mapped | `Fusion:Anh.V3CrossproductAlt({arg0}, {arg1})` |
| QMultQuatQuatAlt | mapped | `Fusion:Anh.QMultQuatQuatAlt({arg0}, {arg1})` |
| QMultQuatVector3Alt | mapped | `Fusion:Anh.QMultQuatVector3Alt({arg0}, {arg1})` |
| QNormalizeAlt | mapped | `Fusion:Anh.QNormalizeAlt({arg0})` |
| QFromAxisAngleAlt | mapped | `Fusion:Anh.QFromAxisAngleAlt({arg0}, {arg1})` |
| QInterpolateAlt | mapped | `Fusion:Anh.QInterpolateAlt({arg0}, {arg1}, {arg2}, {arg3})` |
| V3Dotproduct | mapped | `Fusion:Anh.V3Dotproduct({arg0}, {arg1})` |
| GetArmorARAlt | mapped | `Fusion:Anh.GetArmorARAlt({arg0})` |
| SetArmorARAlt | mapped | `Fusion:Anh.SetArmorARAlt({arg0}, {arg1})` |
| Sv_PadStart | mapped | `Fusion:Anh.Sv_PadStart({arg0}, {arg1}, {arg2})` |
| Sv_PadEnd | mapped | `Fusion:Anh.Sv_PadEnd({arg0}, {arg1}, {arg2})` |
| V3Lerp | mapped | `Fusion:Anh.V3Lerp({arg0}, {arg1}, {arg2})` |
| GenerateBezierPoint | mapped | `Fusion:Anh.GenerateBezierPoint({arg0}, {arg1}, {arg2}, {arg3})` |
| UpdateTubeMesh | mapped | `Fusion:Anh.UpdateTubeMesh({self}, {arg0}, {arg1}, {arg2}, {arg3}, {arg4})` |
| V3Mult | mapped | `Fusion:Anh.V3Mult({arg0}, {arg1})` |
| V3MultByScalar | mapped | `Fusion:Anh.V3MultByScalar({arg0}, {arg1})` |
| Sv_Capitalize | mapped | `Fusion:Anh.Sv_Capitalize({arg0})` |
| Ar_Min | mapped | `Fusion:Anh.Ar_Min({arg0})` |
| Ar_Max | mapped | `Fusion:Anh.Ar_Max({arg0})` |
| Ar_RangeMath | mapped | `Fusion:Anh.Ar_RangeMath({arg0})` |
| GetZoneMinLevel | mapped | `Fusion:Anh.GetZoneMinLevel({arg0})` |
| GetZoneMatchLevel | mapped | `Fusion:Anh.GetZoneMatchLevel({arg0})` |
| GetZoneOwner | mapped | `Fusion:Anh.GetZoneOwner({arg0})` |
| GetZoneLevel | mapped | `Fusion:Anh.GetZoneLevel({arg0})` |
| SetZoneMinLevel | mapped | `Fusion:Anh.SetZoneMinLevel({arg0}, {arg1})` |
| SetZoneOwner | mapped | `Fusion:Anh.SetZoneOwner({arg0}, {arg1})` |
| ArrayToString | mapped | `Fusion:Anh.ArrayToString({arg0})` |
| GetCameraFOV | mapped | `Fusion:Anh.GetCameraFOV({arg0})` |
