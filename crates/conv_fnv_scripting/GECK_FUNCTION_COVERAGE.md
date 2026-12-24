# GECK function coverage (FO3 / FNV -> FO4 Papyrus)

Every vanilla GECK script function of Fallout 3 and Fallout New Vegas, and how BACUP lowers it to FO4 Papyrus.
Script-extender functions (xNVSE, JIP LN, JohnnyGuitar, SUP) are in `NVSE_FUNCTION_COVERAGE.md`.

- **Function list**: the script function table of the GECK executables (FNV GECK 640, FO3 GECK
  567, 640 distinct), the same table the GECK wiki category Functions (GECK) documents.
- **Vanilla calls**: calls in the compiled script text (SCTX) of Fallout3.esm, Anchorage, ThePitt, BrokenSteel, PointLookout,
  Zeta, FalloutNV.esm, DeadMoney, HonestHearts, OldWorldBlues, LonesomeRoad, GunRunnersArsenal and the four FNV packs.
- **Status**: `direct Papyrus` (one FO4 call), `emulated` (several FO4 calls or a constant FO4 itself answers),
  `Fusion:Geck` (the function under its GECK name in FusionPapyrus.dll's `Fusion:Geck`; "FO4's own command" means it
  runs FO4's implementation of the same script command, see `mods/fusion-papyrus-fo4/docs/GECK.md`),
  `LotW native` (a B21_LegendsOfTheWasteland script: `B21_LotW_Script` (radio) / `B21_LotW_Skills` /
  `B21_LotW_Companions` / `B21_LotW_Minigames` / `Fusion:GameMode` / `B21_ConversionCreature` / `FusionFramework:FameInfamy` / `FusionFramework:Karma`),
  `not expressible` (dropped or commented out with the reason given).
- Sources: `src/data/fnv_to_fo4_script_functions.yaml` and `src/function_map.rs` (`VERIFIED_PAIR_FUNCTIONS`,
  `CORPUS_ADAPTERS`, `LEGENDS_SCRIPT_NATIVES`, `LEGENDS_GECK_FUNCTIONS`). Tests: `function_map::tests::vanilla_geck_calls_lower_and_compile`,
  `non_vanilla_geck_calls_lower_and_compile` (lower and compile against the FO4 headers, Fusion:Geck and the LotW scripts).

## Summary

Vanilla-used functions: 390 (107531 calls).

| | Before (functions / calls) | After (functions / calls) |
|---|---|---|
| mapped (any kind) | 173 / 101987 | 363 / 106789 |
| not expressible | 6 / 472 | 27 / 742 |
| unmapped | 211 / 5072 | 0 / 0 |

After, by kind (vanilla-used): Fusion:Geck 125, LotW native 23, direct Papyrus 178, emulated 37, not expressible 27.
Functions no vanilla script calls (178): Fusion:Geck 108, LotW native 2, direct Papyrus 14, emulated 14, not done 1, not expressible 39.

A "before" unmapped call was commented out of the converted script (`; B21 unconverted: ...`). "Not expressible"
calls are still commented out, with the reason, because FO4 has no such system.

## Vanilla-used functions

| Function | Short | Game | Vanilla calls | Status | Note |
|---|---|---|---:|---|---|
| Disable |  | FO3+FNV | 5224 | direct Papyrus |  |
| Enable |  | FO3+FNV | 4992 | direct Papyrus |  |
| SetStage |  | FO3+FNV | 4922 | direct Papyrus |  |
| SetObjectiveDisplayed |  | FO3+FNV | 4305 | emulated |  |
| EvaluatePackage | evp | FO3+FNV | 4146 | direct Papyrus |  |
| SetObjectiveCompleted |  | FO3+FNV | 3219 | emulated |  |
| AddItem |  | FO3+FNV | 2976 | direct Papyrus |  |
| MoveToMarker | MoveTo | FO3+FNV | 2665 | direct Papyrus |  |
| ShowMessage |  | FO3+FNV | 2625 | emulated |  |
| RemoveItem |  | FO3+FNV | 2580 | direct Papyrus |  |
| GetDead |  | FO3+FNV | 2281 | direct Papyrus |  |
| Activate |  | FO3+FNV | 2199 | direct Papyrus | a bare `Ref.Activate` in a quest or result script activates Ref with what last activated it (Fusion:Geck.GetActionRef) |
| PlayGroup |  | FO3+FNV | 1951 | emulated |  |
| GetSecondsPassed |  | FO3+FNV | 1929 | direct Papyrus |  |
| SetActorValue | SetAV | FO3+FNV | 1813 | direct Papyrus |  |
| SayTo |  | FO3+FNV | 1590 | direct Papyrus | Papyrus Say for the player; an NPC target goes through Fusion:Geck.SayToActor, which makes it the speaker's dialogue target first (FO4 judges a loaded speaker's INFO conditions against that target) |
| GetItemCount |  | FO3+FNV | 1494 | direct Papyrus |  |
| AddScriptPackage |  | FO3+FNV | 1492 | Fusion:Geck |  |
| GetStage |  | FO3+FNV | 1474 | direct Papyrus |  |
| RewardXP |  | FO3+FNV | 1469 | direct Papyrus |  |
| StartCombat |  | FO3+FNV | 1329 | direct Papyrus |  |
| GetObjectiveDisplayed |  | FO3+FNV | 1327 | direct Papyrus |  |
| GetObjectiveCompleted |  | FO3+FNV | 1311 | direct Papyrus |  |
| KillActor | kill | FO3+FNV | 1285 | direct Papyrus |  |
| PlaceAtMe |  | FO3+FNV | 1274 | direct Papyrus |  |
| IsActionRef |  | FO3+FNV | 1183 | emulated |  |
| GetDisabled |  | FO3+FNV | 1116 | direct Papyrus |  |
| Say |  | FO3+FNV | 1068 | direct Papyrus |  |
| GetActorValue | GetAV | FO3+FNV | 989 | direct Papyrus |  |
| RemoveFromFaction | Removefac | FO3+FNV | 969 | direct Papyrus |  |
| GetLinkedRef |  | FO3+FNV | 893 | direct Papyrus |  |
| UnLock |  | FO3+FNV | 795 | direct Papyrus |  |
| ResetAI |  | FO3+FNV | 763 | direct Papyrus |  |
| AddToFaction | Addfac | FO3+FNV | 745 | direct Papyrus |  |
| GetInCell |  | FO3+FNV | 716 | Fusion:Geck |  |
| MarkForDelete |  | FO3+FNV | 711 | direct Papyrus |  |
| GetRandomPercent |  | FO3+FNV | 708 | direct Papyrus |  |
| GetSelf | this | FO3+FNV | 692 | direct Papyrus |  |
| PlaySound |  | FO3+FNV | 689 | direct Papyrus |  |
| SetEnemy |  | FO3+FNV | 687 | direct Papyrus |  |
| AddFormToFormList |  | FO3+FNV | 682 | direct Papyrus |  |
| GetStageDone |  | FO3+FNV | 681 | direct Papyrus |  |
| GetDistance |  | FO3+FNV | 651 | direct Papyrus |  |
| StopQuest |  | FO3+FNV | 605 | direct Papyrus |  |
| AddNote | AN | FO3+FNV | 581 | direct Papyrus |  |
| SetDestroyed |  | FO3+FNV | 548 | emulated |  |
| ResurrectActor | resurrect | FO3+FNV | 545 | direct Papyrus |  |
| IsAnimPlaying |  | FO3+FNV | 539 | Fusion:Geck |  |
| SetOpenState |  | FO3+FNV | 534 | emulated |  |
| RestoreActorValue | RestoreAV | FO3+FNV | 524 | direct Papyrus |  |
| ApplyImageSpaceModifier | imod | FO3+FNV | 520 | direct Papyrus |  |
| GetActionRef | getAR | FO3+FNV | 520 | direct Papyrus |  |
| StartQuest |  | FO3+FNV | 508 | direct Papyrus |  |
| AddReputation |  | FNV | 504 | LotW native |  |
| StopCombat |  | FO3+FNV | 461 | direct Papyrus |  |
| SetUnconscious |  | FO3+FNV | 456 | emulated |  |
| PlayIdle |  | FO3+FNV | 450 | direct Papyrus |  |
| PlayMagicShaderVisuals | PMS | FO3+FNV | 447 | direct Papyrus |  |
| GetQuestRunning | GetQR | FO3+FNV | 436 | direct Papyrus |  |
| GetHasNote | GetN | FO3+FNV | 435 | direct Papyrus |  |
| Lock |  | FO3+FNV | 429 | direct Papyrus |  |
| IsInCombat |  | FO3+FNV | 427 | direct Papyrus |  |
| SetGhost |  | FO3+FNV | 396 | emulated |  |
| Look |  | FO3+FNV | 390 | direct Papyrus |  |
| GetIsReference |  | FO3+FNV | 389 | emulated |  |
| ShowMap |  | FO3+FNV | 389 | direct Papyrus |  |
| SwapTextureOnRef | SwapTexture | FNV | 383 | Fusion:Geck | Fusion:Geck.SwapTextureOnRef: unique material copy with the slot texture replaced; re-applied whenever the reference's 3D loads again, kept in the co-save |
| RemovePerk |  | FO3+FNV | 377 | direct Papyrus |  |
| RewardKarma |  | FO3+FNV | 371 | LotW native |  |
| ShowBarterMenu | sbm | FO3+FNV | 359 | direct Papyrus |  |
| PlaceLeveledActorAtMe |  | FO3+FNV | 354 | direct Papyrus |  |
| SetPlayerTeammate |  | FO3+FNV | 342 | emulated |  |
| StopLook |  | FO3+FNV | 341 | direct Papyrus |  |
| GetButtonPressed |  | FO3+FNV | 328 | direct Papyrus |  |
| DisablePlayerControls |  | FO3+FNV | 321 | Fusion:Geck |  |
| AddAchievement |  | FO3+FNV | 319 | Fusion:Geck | `Fusion:Geck.AddAchievement` (library lane lib-e) |
| SetRestrained |  | FO3+FNV | 317 | emulated |  |
| RemoveScriptPackage |  | FO3+FNV | 310 | Fusion:Geck |  |
| EquipItem | EquipObject | FO3+FNV | 298 | direct Papyrus |  |
| RemoveAllTypedItems |  | FNV | 295 | Fusion:Geck |  |
| GetIsID |  | FO3+FNV | 292 | emulated |  |
| AddItemHealthPercent |  | FO3+FNV | 286 | direct Papyrus |  |
| EnablePlayerControls |  | FO3+FNV | 283 | Fusion:Geck |  |
| CastImmediateOnSelf | cios | FO3+FNV | 280 | direct Papyrus | an enchantment goes through Fusion:Geck.CastImmediateOnSelf (FO4 Papyrus casts spells only) |
| PlaySound3D |  | FO3+FNV | 277 | direct Papyrus |  |
| MoveToMarkerWithFade | MoveToFade | FNV | 272 | direct Papyrus |  |
| GetQuestCompleted | GetQC | FO3+FNV | 269 | direct Papyrus |  |
| GetOpenState |  | FO3+FNV | 268 | direct Papyrus |  |
| GetInFaction |  | FO3+FNV | 259 | direct Papyrus |  |
| StopMagicShaderVisuals | SMS | FO3+FNV | 257 | direct Papyrus |  |
| SetReputation |  | FNV | 255 | LotW native |  |
| DamageActorValue | DamageAV | FO3+FNV | 250 | direct Papyrus |  |
| AddPerk |  | FO3+FNV | 248 | direct Papyrus |  |
| IgnoreCrime |  | FO3+FNV | 244 | Fusion:Geck |  |
| SetQuestDelay |  | FO3+FNV | 237 | Fusion:Geck |  |
| GetInWorldspace |  | FO3+FNV | 230 | emulated |  |
| GetInSameCell |  | FO3+FNV | 226 | emulated |  |
| GetGameSetting | GetGS | FO3+FNV | 222 | Fusion:Geck |  |
| GetReputation |  | FNV | 220 | LotW native |  |
| SetCombatStyle | setcs | FO3+FNV | 206 | direct Papyrus |  |
| DamageObject | do | FO3+FNV | 201 | direct Papyrus |  |
| RemoveSpell |  | FO3+FNV | 197 | direct Papyrus |  |
| SetPos |  | FO3+FNV | 194 | Fusion:Geck |  |
| SetAlly |  | FO3+FNV | 191 | direct Papyrus |  |
| SetFactionRank |  | FO3+FNV | 189 | direct Papyrus |  |
| SetOwnership |  | FO3+FNV | 187 | direct Papyrus |  |
| SetActorAlpha | SAA | FO3+FNV | 186 | direct Papyrus |  |
| FireWeapon |  | FO3+FNV | 175 | direct Papyrus |  |
| RemoveNote | RN | FO3+FNV | 172 | direct Papyrus |  |
| ForceTerminalBack |  | FO3+FNV | 171 | Fusion:Geck | `Fusion:Geck.ForceTerminalBack` (library lane lib-e) |
| CompleteAllObjectives |  | FO3+FNV | 170 | direct Papyrus |  |
| HasPerk |  | FO3+FNV | 165 | direct Papyrus |  |
| EnterTrigger |  | FO3+FNV | 162 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetEquipped |  | FO3+FNV | 159 | direct Papyrus |  |
| GetCurrentTime |  | FO3+FNV | 157 | emulated |  |
| StartConversation |  | FO3+FNV | 151 | Fusion:Geck | NPC to NPC with a topic: the speaker says it; the INFO choices (TCLT) that follow go through Fusion:Geck.SayReply (`dialogue::attach_conversation_replies`) |
| GetReputationThreshold |  | FNV | 150 | LotW native |  |
| GetDeadCount |  | FO3+FNV | 143 | direct Papyrus |  |
| IncrementScriptedChallenge |  | FNV | 134 | Fusion:Geck |  |
| RemoveMe |  | FO3+FNV | 134 | direct Papyrus |  |
| SetEssential |  | FO3+FNV | 133 | emulated |  |
| SetIgnoreFriendlyHits | sifh | FO3+FNV | 132 | emulated |  |
| GetPos |  | FO3+FNV | 131 | direct Papyrus |  |
| CompleteQuest |  | FO3+FNV | 128 | direct Papyrus |  |
| StopCombatAlarmOnActor | SCAOnActor | FO3+FNV | 128 | direct Papyrus |  |
| ModActorValue | ModAV | FO3+FNV | 126 | direct Papyrus |  |
| GetIsCurrentPackage |  | FO3+FNV | 116 | emulated |  |
| RemoveImageSpaceModifier | rimod | FO3+FNV | 115 | direct Papyrus |  |
| GetDetected |  | FO3+FNV | 114 | direct Papyrus |  |
| ShowWarning |  | FO3+FNV | 113 | direct Papyrus |  |
| IsKiller |  | FO3+FNV | 106 | emulated |  |
| SendAssaultAlarm |  | FO3+FNV | 106 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| Dispel |  | FO3+FNV | 99 | direct Papyrus | an enchantment goes through Fusion:Geck.Dispel (FO4 Papyrus dispels spells only) |
| GetCombatTarget |  | FO3+FNV | 99 | direct Papyrus |  |
| RemoveAllItems |  | FO3+FNV | 97 | direct Papyrus |  |
| EnableFastTravel | EnableFast | FO3+FNV | 94 | Fusion:Geck |  |
| GetDestructionStage |  | FO3+FNV | 94 | direct Papyrus |  |
| ResetHealth |  | FO3+FNV | 94 | direct Papyrus |  |
| GetDestroyed |  | FO3+FNV | 91 | direct Papyrus |  |
| SetAngle |  | FO3+FNV | 88 | Fusion:Geck |  |
| Autosave |  | FO3+FNV | 82 | direct Papyrus |  |
| ForceActiveQuest |  | FO3+FNV | 82 | direct Papyrus |  |
| GetLocked |  | FO3+FNV | 81 | direct Papyrus |  |
| GetHealthPercentage |  | FO3+FNV | 78 | direct Papyrus |  |
| ShowRepairMenu | srm | FO3+FNV | 77 | Fusion:Geck | `Fusion:Geck.ShowRepairMenu` (library lane lib-e) |
| GetSitting |  | FO3+FNV | 75 | direct Papyrus |  |
| IsPlayerInRegion |  | FNV | 75 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetLineOfSight | GetLOS | FO3+FNV | 74 | direct Papyrus |  |
| SetPlayerTagSkill |  | FO3+FNV | 74 | Fusion:Geck |  |
| Abs |  | FO3+FNV | 73 | direct Papyrus |  |
| PushActorAway |  | FO3+FNV | 73 | direct Papyrus |  |
| UnequipItem | UnEquipObject | FO3+FNV | 73 | direct Papyrus |  |
| SetBroadcastState |  | FO3+FNV | 72 | LotW native |  |
| AddSpell |  | FO3+FNV | 71 | direct Papyrus |  |
| GetMapMarkerVisible |  | FO3+FNV | 71 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsLimbGone |  | FO3+FNV | 66 | LotW native |  |
| GetLevel |  | FO3+FNV | 64 | direct Papyrus |  |
| PlayBink |  | FO3+FNV | 64 | direct Papyrus |  |
| GetUnconscious |  | FO3+FNV | 62 | direct Papyrus |  |
| UseWeapon |  | FO3+FNV | 62 | Fusion:Geck |  |
| IsSneaking |  | FO3+FNV | 61 | direct Papyrus |  |
| HasMagicEffect |  | FO3+FNV | 60 | direct Papyrus |  |
| DropMe |  | FO3+FNV | 58 | direct Papyrus |  |
| SetAlert |  | FO3+FNV | 58 | emulated |  |
| SetQuestObject |  | FO3+FNV | 57 | Fusion:Geck | every item of the base is a quest item (cannot be dropped, sold or stored) while set |
| IsImageSpaceActive |  | FO3+FNV | 54 | Fusion:Geck |  |
| HasLoaded3D |  | FO3+FNV | 52 | direct Papyrus |  |
| ModPCMiscStat | ModPCMS | FO3+FNV | 52 | Fusion:Geck |  |
| IsInInterior |  | FO3+FNV | 51 | direct Papyrus |  |
| PlayMusic |  | FO3+FNV | 46 | direct Papyrus |  |
| GetAnimAction |  | FO3+FNV | 45 | Fusion:Geck |  |
| OpenTeammateContainer |  | FO3+FNV | 45 | direct Papyrus |  |
| UnlockChallenge |  | FNV | 44 | Fusion:Geck |  |
| GetCurrentAIProcedure |  | FO3+FNV | 42 | Fusion:Geck | Fusion:Geck native: FO4's own codes, plus 4 in a scripted conversation, 16 fleeing, 8 asleep, 43 on a converted Dialogue package |
| SetTalkingActivatorActor |  | FO3+FNV | 42 | Fusion:Geck |  |
| ModDisposition |  | FO3+FNV | 41 | Fusion:Geck | disposition kept per actor pair; also sets the relationship rank, which converted GetDisposition conditions read |
| IsOwner |  | FO3+FNV | 40 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsSpellTarget |  | FO3+FNV | 40 | Fusion:Geck |  |
| GetDayOfWeek |  | FO3+FNV | 39 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetPlayerTeammate |  | FO3+FNV | 38 | direct Papyrus |  |
| SetSecuritronExpression | setsecexp | FNV | 37 | Fusion:Geck | swaps the face-screen texture (`creatures\securitron\<face>_<expression>`) through SwapTextureOnRef |
| SetActorFullName |  | FO3+FNV | 36 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ClearOwnership |  | FO3+FNV | 34 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetRumble |  | FO3+FNV | 34 | direct Papyrus |  |
| SetActorsAI |  | FO3+FNV | 33 | emulated |  |
| GetCurrentAIPackage |  | FO3+FNV | 32 | Fusion:Geck | Fusion:Geck native: a converted package's source type (FNVFormData PackageType) in GECK codes, 5 in combat, 6 in a scripted conversation |
| GetTalkedToPC |  | FO3+FNV | 32 | Fusion:Geck |  |
| PurgeCellBuffers | pcb | FO3+FNV | 32 | Fusion:Geck | `Fusion:Geck.PurgeCellBuffers` (library lane lib-e) |
| AddSPECIALPoints |  | FO3+FNV | 31 | not expressible | FO4's SPECIAL menu has its own point pool |
| ForceActorValue | ForceAV | FO3+FNV | 31 | LotW native |  |
| IsTalking |  | FO3+FNV | 31 | direct Papyrus |  |
| GetInCellParam |  | FO3+FNV | 30 | Fusion:Geck |  |
| GetPCIsSex |  | FO3+FNV | 30 | emulated |  |
| GetPermanentActorValue | GetPermAV | FO3+FNV | 29 | LotW native |  |
| PipBoyRadioOff |  | FO3+FNV | 29 | direct Papyrus |  |
| ShowCaravanMenu | crvn | FNV | 29 | LotW native | `B21_LotW_Minigames.ShowCaravanMenu` |
| GetInZone |  | FO3+FNV | 26 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ScriptEffectElapsedSeconds |  | FO3+FNV | 26 | Fusion:Geck |  |
| SetScale |  | FO3+FNV | 26 | direct Papyrus |  |
| StartRadioConversation |  | FO3+FNV | 26 | LotW native |  |
| GetCasinoWinningsLevel |  | FNV | 24 | LotW native | `B21_LotW_Minigames.GetCasinoWinningsLevel` |
| IsInCriticalStage |  | FO3+FNV | 24 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetPCEnemyofFaction |  | FO3+FNV | 24 | direct Papyrus |  |
| GetChallengeCompleted |  | FNV | 23 | Fusion:Geck |  |
| IsPlayerTagSkill |  | FO3+FNV | 23 | Fusion:Geck |  |
| IsWeaponOut |  | FO3+FNV | 23 | direct Papyrus |  |
| AddItemToLeveledList |  | FO3+FNV | 22 | direct Papyrus |  |
| IsIdlePlaying |  | FO3+FNV | 22 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetActorRefEssential |  | FNV | 22 | emulated |  |
| SetInChargen |  | FO3+FNV | 22 | Fusion:Geck |  |
| ResetInventory |  | FO3+FNV | 21 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| MenuMode |  | FO3+FNV | 19 | direct Papyrus |  |
| RemoveFromAllFactions |  | FO3+FNV | 19 | direct Papyrus |  |
| SetCellOwnership |  | FO3+FNV | 19 | Fusion:Geck |  |
| AddTopic |  | FO3+FNV | 18 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetCriticalStage |  | FO3+FNV | 18 | direct Papyrus |  |
| ExitGame | exit | FO3+FNV | 17 | direct Papyrus |  |
| GetAngle |  | FO3+FNV | 17 | direct Papyrus |  |
| GetPCMiscStat | GetPCMS | FO3+FNV | 17 | direct Papyrus |  |
| IsPS3 |  | FO3+FNV | 17 | direct Papyrus |  |
| AlwaysShowActorSubtitles |  | FNV | 16 | Fusion:Geck | `Fusion:Geck.AlwaysShowActorSubtitles` (library lane lib-e) |
| DisableNavMesh |  | FO3+FNV | 16 | Fusion:Geck | Fusion:Geck.DisableNavMesh cuts the navmesh's portal edges, again after every cell reload; kept in the co-save. The argument is FormID text: one naming a converted navmesh binds it, EditorID text (release builds keep none) or a FormID of no navmesh does nothing, as in game |
| EnableNavMesh |  | FO3+FNV | 16 | Fusion:Geck | Fusion:Geck.EnableNavMesh re-opens those edges; arguments as DisableNavMesh |
| GetPCIsRace |  | FO3+FNV | 16 | emulated |  |
| IsCombatTarget |  | FO3+FNV | 16 | Fusion:Geck |  |
| IsInList |  | FO3+FNV | 16 | direct Papyrus |  |
| SetCellImageSpace |  | FO3+FNV | 16 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetForceSneak |  | FO3+FNV | 16 | LotW native |  |
| SetVATSTarget |  | FO3+FNV | 16 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ShowBarberMenu |  | FO3+FNV | 16 | direct Papyrus |  |
| GetWeaponAnimType |  | FO3+FNV | 15 | Fusion:Geck |  |
| SetMerchantContainer |  | FO3+FNV | 15 | Fusion:Geck | FO4 keeps the container on the vendor faction; the faction is changed (and saved) |
| ShowRecipeMenu | craft | FNV | 15 | LotW native | `B21_LotW_Script.ShowRecipeMenu(category)`: FO4's CookingMenu on a hidden type-5 bench (recipes: `conv_rules_legacy::translate::recipes`) |
| GetFactionRelation |  | FO3+FNV | 14 | direct Papyrus |  |
| GetIsAlerted |  | FO3+FNV | 14 | direct Papyrus |  |
| IsGoreDisabled |  | FO3+FNV | 14 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetWeather | sw | FO3+FNV | 14 | direct Papyrus |  |
| SexChange |  | FO3+FNV | 14 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ForceWeather | fw | FO3+FNV | 13 | direct Papyrus |  |
| GetHeadingAngle |  | FO3+FNV | 13 | direct Papyrus |  |
| SetCellPublicFlag | setpublic | FO3+FNV | 13 | emulated |  |
| Tan |  | FO3+FNV | 13 | Fusion:Geck |  |
| ForceFlee | Flee | FO3+FNV | 12 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetForceSneak |  | FO3+FNV | 12 | Fusion:Geck |  |
| Reset3DState |  | FO3+FNV | 12 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetNPCRadio | snr | FO3+FNV | 12 | LotW native |  |
| SetPackDuration | SPDur | FO3+FNV | 12 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetTagSkills |  | FO3+FNV | 12 | not expressible | LotW picks tag skills in the alternate start's character step |
| DispelAllSpells |  | FO3+FNV | 11 | direct Papyrus |  |
| GetContainer |  | FO3+FNV | 11 | direct Papyrus |  |
| GetGlobalValue |  | FO3+FNV | 11 | direct Papyrus |  |
| GetIsCreatureType |  | FO3+FNV | 11 | Fusion:Geck | Fusion:Geck native: the catalog's source creature type, else the ActorType keywords (FO4's own command always reads 0) |
| IsHardcore |  | FNV | 11 | emulated |  |
| IsWeaponInList |  | FO3+FNV | 11 | emulated |  |
| ReleaseWeatherOverride | rwo | FO3+FNV | 11 | direct Papyrus |  |
| RemoveReputation |  | FNV | 11 | LotW native |  |
| SetLocationSpecificLoadScreensOnly |  | FO3+FNV | 11 | not expressible | FO4 picks load screens by their own conditions |
| AddReputationExact |  | FNV | 10 | LotW native |  |
| GetLockLevel |  | FO3+FNV | 10 | direct Papyrus |  |
| AttachAshPile |  | FO3+FNV | 9 | direct Papyrus |  |
| ResetPipboyManager |  | FO3+FNV | 9 | not expressible | FO4's PipboyManager rebuilds the Pip-Boy on every open (InitPipboy from OnPipboyOpenAnim) and tears it down on close |
| ResetQuest |  | FO3+FNV | 9 | direct Papyrus |  |
| GetFurnitureMarkerID |  | FO3+FNV | 8 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIsSex |  | FO3+FNV | 8 | emulated |  |
| GetSleeping |  | FO3+FNV | 8 | direct Papyrus |  |
| IsActor |  | FO3+FNV | 8 | emulated |  |
| IsDLCInstalled | hasdlc | FNV | 8 | direct Papyrus |  |
| ModWeaponHealthPerc |  | FO3+FNV | 8 | not expressible | FO4 weapons have no condition |
| SetItemValue |  | FO3+FNV | 8 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| TriggerScreenSplatter | tssp | FNV | 8 | direct Papyrus |  |
| AutoDisplayObjectives |  | FO3+FNV | 7 | not expressible | FO4 always shows quest objectives (its AutoDisplayObjectives command is empty) |
| ForceSave |  | FO3+FNV | 7 | direct Papyrus |  |
| GetPCEnemyofFaction |  | FO3+FNV | 7 | direct Papyrus |  |
| GetRestrained |  | FO3+FNV | 7 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetShouldAttack |  | FO3+FNV | 7 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsCurrentFurnitureRef |  | FO3+FNV | 7 | Fusion:Geck |  |
| IsRaining |  | FO3+FNV | 7 | emulated |  |
| MatchRace |  | FO3+FNV | 7 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| PipboyRadio | prad | FO3+FNV | 7 | LotW native |  |
| SetCellFullName |  | FO3+FNV | 7 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetGlobalTimeMultiplier | sgtm | FO3+FNV | 7 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetNoActivationSound |  | FO3+FNV | 7 | Fusion:Geck | the sound played when something cannot be activated |
| SetPCYoung |  | FO3+FNV | 7 | not expressible | Commented out: FO4 has no young-player presentation switch; AgeRace carries the child race |
| StartCannibal |  | FO3+FNV | 7 | direct Papyrus |  |
| TriggerHitShader | ths | FO3+FNV | 7 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| AgeRace |  | FO3+FNV | 6 | Fusion:Geck | the converted human races are FO4's HumanRace and HumanChildRace, one age step apart |
| ClearFactionPlayerEnemyFlag |  | FO3+FNV | 6 | direct Papyrus |  |
| ForceRadioStationUpdate | FRSU | FO3+FNV | 6 | Fusion:Geck | `Fusion:Geck.ForceRadioStationUpdate` (library lane lib-e) |
| GetBaseActorValue | GetBaseAV | FO3+FNV | 6 | direct Papyrus |  |
| GetBroadcastState |  | FO3+FNV | 6 | LotW native |  |
| GetWeaponHealthPerc |  | FO3+FNV | 6 | emulated |  |
| HasBeenEaten |  | FO3+FNV | 6 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsPlayerMovingIntoNewSpace |  | FO3+FNV | 6 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SendTrespassAlarm |  | FO3+FNV | 6 | direct Papyrus |  |
| SetLevel |  | FO3+FNV | 6 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ShowBlackJackMenuParams | sbjmp | FNV | 6 | LotW native | `B21_LotW_Minigames.ShowBlackjackMenu` |
| ShowRouletteMenuParams | srmp | FNV | 6 | LotW native | `B21_LotW_Minigames.ShowRouletteMenu` |
| GetIgnoreCrime |  | FO3+FNV | 5 | Fusion:Geck |  |
| GetIsLockBroken |  | FO3+FNV | 5 | direct Papyrus |  |
| GetKnockedState |  | FO3+FNV | 5 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetOwnerLastTarget | golt | FNV | 5 | Fusion:Geck | the last target the owner hit, else its combat target; a weapon script registers its owner's hits on equip (RegisterForOwnerHits), which also sends it OnHit |
| GetPlayerControlsDisabled |  | FO3+FNV | 5 | emulated |  |
| GetPlayerName |  | FO3+FNV | 5 | not expressible | FO4's GetPlayerName command is empty |
| GetScale |  | FO3+FNV | 5 | direct Papyrus |  |
| IsPC1stPerson | pc1st | FO3+FNV | 5 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| MatchFaceGeometry |  | FO3+FNV | 5 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| RemoveRecurringFromChallenge | rrfc | FNV | 5 | Fusion:Geck |  |
| Rotate |  | FO3+FNV | 5 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetAllVisible |  | FO3+FNV | 5 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetLastExtDoorActivated |  | FO3+FNV | 5 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetPCSleepHours |  | FO3+FNV | 5 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ShowRaceMenu |  | FO3+FNV | 5 | direct Papyrus |  |
| ShowSlotMachineMenuParams | sslmp | FNV | 5 | LotW native | `B21_LotW_Minigames.ShowSlotMachineMenu` |
| ShowTraitMenu | traitmenu | FNV | 5 | not expressible | LotW picks traits in the alternate start's character step |
| SystemSave |  | FNV | 5 | direct Papyrus |  |
| AddCardToPlayer | addcard | FNV | 4 | LotW native | `B21_LotW_Minigames.AddCardToPlayer` (the Caravan collection) |
| AddTagSkills |  | FO3+FNV | 4 | not expressible | LotW picks tag skills in the alternate start's character step |
| CreateDetectionEvent |  | FO3+FNV | 4 | direct Papyrus |  |
| Drop |  | FO3+FNV | 4 | direct Papyrus |  |
| FadeSFX | FSFX | FO3+FNV | 4 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetActorFactionPlayerEnemy |  | FO3+FNV | 4 | emulated |  |
| GetInCharGen |  | FNV | 4 | Fusion:Geck |  |
| GetIsGhost |  | FO3+FNV | 4 | direct Papyrus |  |
| GetKillingBlowLimb |  | FO3+FNV | 4 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetParentRef |  | FO3+FNV | 4 | Fusion:Geck |  |
| GetXPForNextLevel |  | FO3+FNV | 4 | direct Papyrus |  |
| IsAlwaysHardcore | behemoth | FNV | 4 | emulated |  |
| IsPCSleeping |  | FO3+FNV | 4 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ResetInterior |  | FO3+FNV | 4 | direct Papyrus |  |
| SetFactionReaction |  | FO3+FNV | 4 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetPCCanUsePowerArmor |  | FO3+FNV | 4 | not expressible | Commented out: FO4 power armor needs no training (the PowerArmorTraining perk gate is converted away); FNV FreeformPowerArmor keeps its compatibility state |
| SetZoneRespawns |  | FO3+FNV | 4 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ShowPlasticSurgeonMenu |  | FO3+FNV | 4 | direct Papyrus |  |
| ShowTutorialMenu |  | FO3+FNV | 4 | direct Papyrus |  |
| ClearDestruction |  | FO3+FNV | 3 | direct Papyrus |  |
| ClearNoActivationSound |  | FO3+FNV | 3 | Fusion:Geck | restores the default cannot-activate sound |
| DisableAllMines |  | FO3+FNV | 3 | Fusion:Geck | disables every mine in the player's cell (FO4's DisableAllMines command is empty) |
| GetContainerInventoryCount |  | FNV | 3 | direct Papyrus |  |
| IsEssential |  | FO3+FNV | 3 | direct Papyrus |  |
| IsPlayerActionActive |  | FO3+FNV | 3 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsPlayerGrabbedRef |  | FO3+FNV | 3 | emulated |  |
| IsXBox |  | FO3+FNV | 3 | direct Papyrus |  |
| PlaceAtReticle |  | FNV | 3 | Fusion:Geck | places the form where the crosshair ray hits, within the distance limits |
| SetMinimalUse |  | FO3+FNV | 3 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetNoAvoidance |  | FO3+FNV | 3 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetSPECIALPoints |  | FO3+FNV | 3 | not expressible | FO4's SPECIAL menu has its own point pool |
| ShowAllMapMarkers | tmm | FO3+FNV | 3 | direct Papyrus |  |
| Sin |  | FO3+FNV | 3 | Fusion:Geck |  |
| WakeUpPC |  | FO3+FNV | 3 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ClearActorsFactionsPlayerEnemyFlag |  | FO3+FNV | 2 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| EnableLoadingMenu |  | FNV | 2 | not expressible | FO4 shows its loading menu itself |
| GetFriendHit |  | FO3+FNV | 2 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIsCurrentWeather | getweather | FO3+FNV | 2 | emulated |  |
| GetPCSleepHours |  | FO3+FNV | 2 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetVATSMode |  | FO3+FNV | 2 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsActorRefEssential |  | FNV | 2 | direct Papyrus |  |
| IsWin32 |  | FO3+FNV | 2 | direct Papyrus |  |
| PickIdle |  | FO3+FNV | 2 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ResetXP | resetxp | FNV | 2 | Fusion:Geck | sets the player's Experience actor value back to 0 |
| SetAllReachable |  | FO3+FNV | 2 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetDisposition | SetDisp | FO3+FNV | 2 | Fusion:Geck | disposition kept per actor pair; also sets the relationship rank, which converted GetDisposition conditions read |
| SetHardcore |  | FNV | 2 | Fusion:Geck | Hardcore is FO4's Survival difficulty: on sets Survival, off leaves Survival for Normal |
| SetPCToddler |  | FO3+FNV | 2 | not expressible | Commented out: FO4 has no toddler walk animation set |
| SetSceneIsComplex |  | FO3+FNV | 2 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetScreenSplatterFade | sspf | FNV | 2 | not expressible | FO4 screen blood fades by itself |
| SetWeaponHealthPerc |  | FO3+FNV | 2 | not expressible | FO4 weapons have no condition |
| ShowSleepWaitMenu |  | FNV | 2 | Fusion:Geck | opens FO4's SleepWaitMenu; FO4 offers sleep only from a bed |
| Sqrt |  | FO3+FNV | 2 | direct Papyrus |  |
| StartMisterSandMan |  | FO3+FNV | 2 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| StopWaiting |  | FO3+FNV | 2 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| TrapUpdate |  | FO3+FNV | 2 | not expressible | FO4 traps update themselves (its TrapUpdate command is empty) |
| TriggerLODApocalypse |  | FO3+FNV | 2 | not expressible | FO4 object LOD has no destroyed-state set to swap to |
| ClearScreenSplatter | cssp | FNV | 1 | not expressible | FO4 screen blood fades by itself |
| DetonatePlacedExplosives | dpe | FNV | 1 | Fusion:Geck | every live explosive and mine the actor placed goes off |
| GetAlarmed |  | FO3+FNV | 1 | direct Papyrus |  |
| GetArmorRating |  | FO3+FNV | 1 | Fusion:Geck | the physical damage resistance of the actor's equipped armor |
| GetCauseofDeath |  | FO3+FNV | 1 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetHitLocation |  | FO3+FNV | 1 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIgnoreFriendlyHits | gifh | FO3+FNV | 1 | direct Papyrus |  |
| GetIsCreature |  | FO3+FNV | 1 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetLastPlayerAction |  | FO3+FNV | 1 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsChild |  | FO3+FNV | 1 | direct Papyrus |  |
| IsCurrentFurnitureObj |  | FO3+FNV | 1 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| KillQuestUpdates | KQU | FO3+FNV | 1 | not expressible | FO4's KillQuestUpdates command is empty |
| PreloadMagicEffect |  | FO3+FNV | 1 | not expressible | streaming hint; FO4 loads the effect when it is cast |
| RemapWaterType |  | FO3+FNV | 1 | Fusion:Geck | water of one type is the other from then on, in loaded and later cells (saved); Broken Steel's quest 700802 calls it |
| ShowLoveTesterMenuParams | sltmp | FNV | 1 | direct Papyrus | `Game.ShowSPECIALMenu()` (the Vigor Tester re-picks SPECIAL) |
| ShowSPECIALBookMenuParams | ssbmp | FO3+FNV | 1 | direct Papyrus |  |
| TriggerScreenBlood | tsb | FO3+FNV | 1 | direct Papyrus |  |
| Wait |  | FO3+FNV | 1 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |

## Functions no vanilla script calls

| Function | Short | Game | Vanilla calls | Status | Note |
|---|---|---|---:|---|---|
| AddCreatureToLeveledList |  | FO3+FNV | 0 | direct Papyrus |  |
| AddNPCToLeveledList |  | FO3+FNV | 0 | direct Papyrus |  |
| AdvancePCLevel | AdvLevel | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ChallengeLocked |  | FNV | 0 | Fusion:Geck | not completed (Fusion:Geck challenges) |
| Cos |  | FO3+FNV | 0 | Fusion:Geck |  |
| DisableAllActors | DisAA | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| DisableHardcoreTracking | babby | FNV | 0 | not expressible | FO4 Survival has no tracking switch |
| DuplicateAllItems |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| DuplicateNPCStats |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| EssentialDeathReload |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| EvaluateSpellConditions | esc | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| Exists |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| FriendDispositionBoost |  | FO3+FNV | 0 | not expressible | FO4 actors have no disposition |
| GetActorAggroRadiusViolated |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetActorCrimePlayerEnemy |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetActorsInHigh |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetArmorRatingUpperBody |  | FO3+FNV | 0 | not expressible | FO4 armor has per-damage-type resistances, no single armor rating |
| GetAttacked |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetCannibal |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetCasinoWinningStage |  | FNV | 0 | not expressible | FO4 has no casinos |
| GetClothingValue |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetConcussed |  | FO3+FNV | 0 | emulated | FO4's own condition is an empty stub: 0 |
| GetCurrentWeatherPercent | getweatherpct | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetDefaultOpen |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetDetectionLevel |  | FO3+FNV | 0 | emulated | IsDetectedBy: 0 or 3 (FO4 has no intermediate levels in Papyrus) |
| GetDialogueEmotion |  | FO3+FNV | 0 | not expressible | FO4 keeps no current dialogue emotion on actors |
| GetDisposition |  | FO3+FNV | 0 | not expressible | FO4 actors have no disposition |
| GetFactionCombatReaction |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetFactionRank |  | FO3+FNV | 0 | direct Papyrus |  |
| GetFactionRankDifference |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetFactionReaction |  | FO3+FNV | 0 | not expressible | FO4 factions keep combat reactions only, no numeric reaction value |
| GetFatiguePercentage | GetFatigue | FO3+FNV | 0 | not expressible | FO4 actors have no fatigue |
| GetForceHitReaction |  | FNV | 0 | not expressible | FO4 has no forced hit reactions |
| GetForceRun |  | FO3+FNV | 0 | Fusion:Geck |  |
| GetGroupMemberCount |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetGroupTargetCount |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIdleDoneOnce |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIsAlignment |  | FO3+FNV | 0 | emulated | FO4's own condition is an empty stub: 0 |
| GetIsClass |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIsFormType |  | FO3+FNV | 0 | Fusion:Geck | `Fusion:Geck.GetIsFormType` (library lane lib-e) |
| GetIsObjectType |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIsPlayableRace |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIsRace |  | FO3+FNV | 0 | emulated |  |
| GetIsUsedItem |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIsUsedItemEquipType |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIsUsedItemType |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetIsVoiceType |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetLastHitCritical |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetMajorCrimeCount |  | FO3+FNV | 0 | not expressible | FO4 keeps no crime counts |
| GetMinorCrimeCount |  | FO3+FNV | 0 | not expressible | FO4 keeps no crime counts |
| GetOffersServicesNow |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetPackageTarget |  | FO3+FNV | 0 | Fusion:Geck | `Fusion:Geck.GetPackageTarget` (library lane lib-e) |
| GetPCExpelled |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetPCFactionAttack |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetPCFactionMurder |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetPCInFaction |  | FO3+FNV | 0 | direct Papyrus |  |
| GetPCIsClass |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetPlantedExplosive |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetPlayerGrabbedRef |  | FO3+FNV | 0 | direct Papyrus |  |
| GetPlayerTeammateCount |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetQuestVariable |  | FO3+FNV | 0 | not expressible | condition-only in the GECK; scripts read Quest.Variable directly |
| GetRadiationLevel |  | FO3+FNV | 0 | Fusion:Geck | `Fusion:Geck.GetRadiationLevel` (library lane lib-e) |
| GetReputationPct |  | FNV | 0 | LotW native |  |
| GetSandman |  | FO3+FNV | 0 | not expressible | FO4 keeps no Mister Sandman kill state on actors |
| GetScriptVariable |  | FO3+FNV | 0 | not expressible | condition-only in the GECK; scripts read Ref.Variable directly |
| GetSpellUsageNum |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetStartingAngle |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetStartingPos |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetTalkedToPCParam |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetThreatRatio |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetTimeDead |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetTrespassWarningLevel |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetUsedItemActivate |  | FO3+FNV | 0 | not expressible | FO4 keeps no used-item activation state |
| GetUsedItemLevel |  | FO3+FNV | 0 | not expressible | FO4 keeps no used-item level |
| GetVATSBackAreaFree |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetVATSBackTargetVisible |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetVATSFrontAreaFree |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetVATSFrontTargetVisible |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetVATSLeftAreaFree |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetVATSLeftTargetVisible |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetVATSRightAreaFree |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetVATSRightTargetVisible |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| GetVatsTargetHeight |  | FO3+FNV | 0 | emulated | FO4's own condition is an empty stub: 0 |
| GetVATSValue |  | FO3+FNV | 0 | emulated | FO4's own condition is an empty stub: 0 |
| GetWalkSpeed | GetWalk | FO3+FNV | 0 | Fusion:Geck | Actor::GetWalkSpeed |
| GetWindSpeed |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| HasFriendDisposition |  | FO3+FNV | 0 | not expressible | FO4 actors have no disposition |
| IsActorAVictim |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsActorDetected |  | FO3+FNV | 0 | not expressible | FO4 has no detected-by-anyone query |
| IsActorEvil |  | FO3+FNV | 0 | not expressible | FO4 actors have no alignment |
| IsActorsAIOff |  | FO3+FNV | 0 | direct Papyrus |  |
| IsActorTalkingThroughActivator |  | FO3+FNV | 0 | not expressible | FO4 has no talking-activator state query |
| IsCellOwner |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsCloudy |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsCodeRedeemed |  | FNV | 0 | emulated | FO4 has no pre-order codes: 0 |
| IsContinuingPackagePCNear |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsFacingUp |  | FO3+FNV | 0 | emulated | FO4's own condition is an empty stub: 0 |
| IsGreetingPlayer |  | FO3+FNV | 0 | emulated | FO4's own condition is an empty stub: 0 |
| IsInDangerousWater |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsInMyOwnedCell |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsKillerObject |  | FO3+FNV | 0 | emulated | FO4's own condition is an empty stub: 0 |
| IsLastIdlePlayed |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsLeftUp |  | FO3+FNV | 0 | emulated | FO4's own condition is an empty stub: 0 |
| IsLoadingMenuEnabled | LoadMenuCheck | FNV | 0 | emulated | 1 |
| IsMoving |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsNoHumanGoreExe |  | FNV | 0 | emulated | FO4 builds have gore: 0 |
| IsPCAMurderer |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsPleasant |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsRunning |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsSnowing |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsSwimming |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsTalkingActivatorActor |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsTimePassing |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsTrespassing |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsTurning |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsWaiting |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsWaterObject |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| IsWeaponSkillType |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| KillAllActors | killall | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| Log |  | FO3+FNV | 0 | Fusion:Geck |  |
| LoopGroup |  | FO3+FNV | 0 | not expressible | FO4 has no animation groups |
| ModAmountSoldStolen |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ModFactionRank |  | FO3+FNV | 0 | direct Papyrus |  |
| ModFactionReaction |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ModPCAttribute | ModPCA | FO3+FNV | 0 | emulated |  |
| ModScale |  | FO3+FNV | 0 | direct Papyrus |  |
| ObjectUnderReticle |  | FNV | 0 | Fusion:Geck | `Fusion:Geck.ObjectUnderReticle` (library lane lib-e) |
| PersistentRefCount | prc | FNV | 0 | not expressible | debug command with no FO4 equivalent |
| PlaceAtMeHealthPercent |  | FO3+FNV | 0 | direct Papyrus | PlaceAtMe; the health percent is ignored |
| PlayerInRegion |  | FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| PlayMagicEffectVisuals | PME | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| RedeemCode |  | FNV | 0 | not expressible | FO4 has no pre-order codes |
| RemoveMerchantContainer |  | FO3+FNV | 0 | Fusion:Geck |  |
| RemoveReputationExact |  | FNV | 0 | LotW native |  |
| ResetFallDamageTimer |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| RevokeCode |  | FNV | 0 | not expressible | FO4 has no pre-order codes |
| SameFaction |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SameFactionAsPC |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SameRace |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SameRaceAsPC |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SameSex |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SameSexAsPC |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SelectPlayerSpell | spspell | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetActorRefraction | sar | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetAudioMultithreading | SAM | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetCameraFOV | FOV | FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetCasinoWinningsLevel |  | FNV | 0 | not expressible | FO4 has no casinos |
| SetClass |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetDefaultOpen |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetForceRun |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetImageSpace |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetPCExpelled |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetPCFactionAttack |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetPCFactionMurder |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetRadioToDialogueOnlyMode |  | FNV | 0 | not expressible | FO4 radio has no dialogue-only mode |
| SetRigidBodyMass |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetScreenSplatterTexture | sspt | FNV | 0 | not expressible | FO4's screen splatter has no texture setter |
| SetShowQuestItems |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| SetSize | CSize | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ShowChargenMenu | scgm | FO3+FNV | 0 | direct Papyrus |  |
| ShowChargenMenuModValues | scgmod | FO3+FNV | 0 | direct Papyrus |  |
| ShowChargenMenuParams | scgmp | FO3+FNV | 0 | direct Papyrus |  |
| ShowComputersInterface | sci | FO3+FNV | 0 | not expressible | FO4 opens terminals only by activating them |
| ShowHackingMiniGame | shmg | FO3+FNV | 0 | not expressible | FO4 opens hacking only by activating a terminal |
| ShowLockpickMenu | slpm | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ShowLockpickMenuDebug | slpmd | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ShowLoveTesterMenu | sltm | FNV | 0 | direct Papyrus | `Game.ShowSPECIALMenu()` |
| ShowNameMenu |  | FO3+FNV | 0 | not expressible | FO4's ShowNameMenu is an empty stub; the name is set in the face menu |
| ShowQuestStages | SQS | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ShowSPECIALBookMenu | ssbm | FO3+FNV | 0 | direct Papyrus |  |
| ShowTraitSelectMenu | stsm | FNV | 0 | not expressible | traits are picked in the B21_LegendsOfTheWasteland alternate start |
| ShowViewerStrings | svs | FO3+FNV | 0 | not expressible | FO4's command is an empty stub |
| SkipAnim |  | FO3+FNV | 0 | not expressible | FO4's command is an empty stub |
| StopMagicEffectVisuals | SME | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ToggleActorsAI |  | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| ToggleDemigodMode | TDM | FNV | 0 | Fusion:Geck | `Fusion:Geck.ToggleDemigodMode` (library lane lib-e) |
| ToggleMotionBlur | tmb | FO3+FNV | 0 | Fusion:Geck | FO4's own command through Fusion:Geck.Eval/Run |
| TriggerHUDShudder | hudsh | FO3+FNV | 0 | not expressible | FO4's command is an empty stub |

## Unused in the GECK (out of scope)

The GECK wiki category Unused Functions lists 112 functions. They are out of scope, except the ones a
vanilla script still calls, which stay covered: SetAllReachable (2 calls, LotW native), TrapUpdate (2 calls, not expressible).

In the GECK function table: AddFlames, AdvancePCSkill, CanHaveFlames, Cast, ClearTrackedCells, DisableLinkedPathPoints, DumpMasterFileSeekData, EnableCellTracking, EnableLinkedPathPoints, ForceTakeCover, FunctionUnused16, FunctionUnused19, FunctionUnused20, GetAmountSoldStolen, GetBarterGold, GetClassDefaultMatch, GetCrime, GetCrimeKnown, GetDialogueEmotionValue, GetDisease, GetDLCCount, GetGold, GetIsClassDefault, GetNoRumors, GetPersuasionNumber, GetPlayerHasLastRiddenHorse, GetTotalPersuasionNumber, GetVampire, HasFlames, IsActorUsingATorch, IsGuard, IsHorseStolen, IsPlayersLastRiddenHorse, IsRidingHorse, IsShieldOut, IsTorchOut, ModBarterGold, ModPCSkill, PrintTrackedCells, RemoveFlames, SetAtStart, SetBarterGold, SetCasinoCheatLevel, SetNoRumors, ShowBlackJackMenu, ShowClassMenu, ShowDialogSubtitles, ShowRouletteMenu, ShowSlotMachineMenu, ShowSpellMaking, ShowSurgeryMenu, StartMasterFileSeekData, StreamMusic, UnusedFunction, UnusedFunction0, UnusedFunction1, UnusedFunction10, UnusedFunction11, UnusedFunction12, UnusedFunction13, UnusedFunction14, UnusedFunction15, UnusedFunction17, UnusedFunction18, UnusedFunction21, UnusedFunction22, UnusedFunction26, UnusedFunction27, UnusedFunction28, UnusedFunction29, UnusedFunction9, WhichServiceMenu.

Not in the FO3/FNV GECK function table (Oblivion leftovers, console-only or renamed): BeginTrace, BetaComment, CalcPathToPoint, DebugMilesPS3, DumpNiUpdates, EvalActorTextures, ForceFileCache, ForceRSXCrash, FreezeRenderAccumulation, IgnoreRenderPass, OutputArchiveProfile, PlayExplosion, PrintAIList, PrintNPCDialog, ResetMemContexts, ResetPerformanceTimers, RunMemoryPass, ScreenBloodTest, SetDepthOfFieldRange, SetHDRParam, SetImageSpaceGlow, SetTargetDOF, ShowPivot, ShowWhoDetectsPlayer, TestDegrade, ToggleActorMover, ToggleBoundVisGeom, ToggleCombatStats, ToggleDetectionStats, ToggleFullScreenMotionBlur, ToggleHDRDebug, ToggleMultiboundCheck, TogglePathLine, ToggleSPURenderBatch, ToggleSPUTransformUpdate, ToggleShadowVolumes, ToggleTestLight, WasteMemory.
