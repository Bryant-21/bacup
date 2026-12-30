//! Loaders for the embedded function and actor-value maps. Keys are lower-case.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError};

use fnv_script_native::function_map::FunctionMap as NativeFunctionMap;

const VERIFIED_PAIR_FUNCTIONS: &str = r#"
GetDead:
  papyrus: "({self} as Actor).IsDead()"
  arg_kinds: []
  return_kind: bool
IsInCombat:
  papyrus: "({self} as Actor).IsInCombat()"
  arg_kinds: []
  return_kind: bool
IsActionRef:
  papyrus: "({arg0} == akActionRef)"
  arg_kinds: [object]
  return_kind: bool
ShowMessage:
  papyrus: "{arg0}.Show()"
  arg_kinds: [message]
  return_kind: int
GetSelf:
  papyrus: "{self}"
  arg_kinds: []
  return_kind: object_reference
GetSitting:
  papyrus: "({self} as Actor).GetSitState()"
  arg_kinds: []
  return_kind: int
GetInSameCell:
  papyrus: "({self}.GetParentCell() == {arg0}.GetParentCell())"
  arg_kinds: [object_reference]
  return_kind: bool
SetObjectiveDisplayed:
  papyrus: "{arg0}.SetObjectiveDisplayed({arg1}, {arg2} != 0)"
  arg_kinds: [quest, int, int]
  return_kind: void
SetObjectiveCompleted:
  papyrus: "{arg0}.SetObjectiveCompleted({arg1}, {arg2} != 0)"
  arg_kinds: [quest, int, int]
  return_kind: void
SetRestrained:
  papyrus: "({self} as Actor).SetRestrained({arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
AddToFaction:
  papyrus: "{self}.AddToFaction({arg0})"
  arg_kinds: [faction]
  return_kind: void
AddScriptPackage:
  rewrite: drop_with_warning
  reason: "FNV AddScriptPackage requires a verified converted PACK procedure and transition adapter"
  strict_failure: true
RewardXP:
  rewrite: drop_with_warning
  reason: "FNV RewardXP is enabled only for audited quest fragments"
  strict_failure: true
AddPerk:
  rewrite: drop_with_warning
  reason: "FNV AddPerk is enabled only for audited player-target quest fragments"
  strict_failure: true
SetPCCanUsePowerArmor:
  rewrite: drop_with_warning
  reason: "FO4 has no power-armor training gate; audited fragments use compatibility state"
  strict_failure: true
GetButtonPressed:
  rewrite: drop_with_warning
  reason: "FNV companion dialogue button polling requires an explicit FO4 UI/dialogue adapter"
  strict_failure: true
SayTo:
  rewrite: drop_with_warning
  reason: "FNV SayTo requires a verified FO4 dialogue scene adapter"
  strict_failure: true
SendAssaultAlarm:
  rewrite: drop_with_warning
  reason: "FNV SendAssaultAlarm faction semantics are not verified for FO4"
  strict_failure: true
"#;

const RENOLDS_TRIGGER_ADAPTERS: &str = r#"
AddScriptPackage:
  expansion: |
    If {arg0} == TechaticupNCRRenoldsDialoguePackage && TechaticupNCRRenoldsDialoguePackageData != None
      TechaticupNCRRenoldsDialoguePackageData.ApplyToRef({self})
      {self}.EvaluatePackage(true)
    EndIf
  arg_kinds: [package]
  return_kind: void
"#;

const HOSTAGE_ACTOR_ADAPTERS: &str = r#"
Activate:
  papyrus: "Self.Activate(akActionRef, true)"
  arg_kinds: []
  return_kind: void
ShowMessage:
  expansion: "Button = {arg0}.Show()"
  arg_kinds: [message]
  return_kind: void
GetButtonPressed:
  papyrus: "Button"
  arg_kinds: []
  return_kind: int
SayTecMineHostageFreedGreeting:
  papyrus: "{self}.SayCustom(TecMineHostageFreedGreeting, None, false, {arg0})"
  arg_kinds: [actor]
  return_kind: void
IgnoreCrime:
  expansion: |
    If {arg0} != 0
      {self}.SetCrimeFaction(None)
    Else
      {self}.SetCrimeFaction(NCRFactionNV)
    EndIf
  arg_kinds: [int]
  return_kind: void
AddToFaction:
  expansion: |
    If {arg1} == 0
      {self}.AddToFaction({arg0})
    EndIf
  arg_kinds: [faction, int]
  return_kind: void
SendAssaultAlarm:
  expansion: |
    If {arg0} == Game.GetPlayer() && {arg1} == CaesarsLegionTechMineFaction
      {arg1}.SendAssaultAlarm()
    EndIf
  arg_kinds: [actor, faction]
  return_kind: void
AddScriptPackage:
  expansion: |
    If {arg0} == TecMineHostageEscape && TecMineHostageEscapeData != None
      TecMineHostageEscapeData.ApplyToRef({self})
      {self}.EvaluatePackage(true)
    EndIf
  arg_kinds: [package]
  return_kind: void
MarkHostageDead:
  papyrus: "{self}.MarkHostageDead()"
  arg_kinds: []
  return_kind: void
AddFreedHostage:
  papyrus: "{self}.AddFreedHostage()"
  arg_kinds: []
  return_kind: void
"#;

const VTECHATTICUP_FRAGMENT_ADAPTERS: &str = r#"
RewardXP:
  papyrus: "Game.RewardPlayerXP({arg0}, false)"
  arg_kinds: [int]
  return_kind: void
CompleteQuest:
  papyrus: "{arg0}.CompleteQuest()"
  arg_kinds: [quest]
  return_kind: void
"#;

const POWER_ARMOR_FRAGMENT_ADAPTERS: &str = r#"
AddPerk:
  papyrus: "Game.GetPlayer().AddPerk({arg0}, true)"
  arg_kinds: [perk]
  return_kind: void
SetPCCanUsePowerArmor:
  papyrus: "FNVSliceCompat.SetPCCanUsePowerArmor({arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
"#;

const VTECHATTICUP_INFO_ADAPTERS: &str = r#"
SetVTechatticupHostageStorVar:
  papyrus: "VTechatticup.HostageStorVar = {arg0}"
  arg_kinds: [int]
  return_kind: void
"#;

/// FO4 equivalents for the GECK functions scripts use most, for every script but the audited exact-slice ones. `Name/N`
/// entries are GECK calls with N arguments (optional ones given); `ignored` arguments have no FO4 counterpart. Notes and
/// package overrides stay unconverted: FO4 has no system that would read them. Reputation and karma lower in the shared
/// map, to Fusion Framework's natives.
const CORPUS_ADAPTERS: &str = r#"
RewardXP:
  papyrus: "Game.RewardPlayerXP({arg0} as Int)"
  arg_kinds: [int]
  return_kind: void
AddFormToFormList:
  papyrus: "({arg0} as FormList).AddForm({arg1})"
  arg_kinds: [formkey, formkey]
  return_kind: void
GetObjectiveDisplayed:
  papyrus: "({arg0}.IsObjectiveDisplayed({arg1}) as Int)"
  arg_kinds: [quest, int]
  return_kind: int
GetStageDone:
  papyrus: "({arg0}.GetStageDone({arg1}) as Int)"
  arg_kinds: [quest, int]
  return_kind: int
CompleteAllObjectives:
  papyrus: "{arg0}.CompleteAllObjectives()"
  arg_kinds: [quest]
  return_kind: void
RemoveFromFaction:
  papyrus: "({self} as Actor).RemoveFromFaction({arg0})"
  arg_kinds: [faction]
  return_kind: void
AddToFaction/2:
  papyrus: "({self} as Actor).SetFactionRank({arg0}, {arg1} as Int)"
  arg_kinds: [faction, int]
  return_kind: void
SetFactionRank:
  papyrus: "({self} as Actor).SetFactionRank({arg0}, {arg1} as Int)"
  arg_kinds: [faction, int]
  return_kind: void
# FO4's Say judges a loaded speaker's INFO conditions against its dialogue target and ignores the target argument:
# Fusion:Geck sets that target first. Say goes there too: it keeps FO4 from losing a line that follows another.
SayTo/2:
  papyrus: "Fusion:Geck.SayToActor({self}, {arg1}, {arg0})"
  arg_kinds: [object_reference, topic]
  return_kind: void
SayTo/3:
  papyrus: "Fusion:Geck.SayToActor({self}, {arg1}, {arg0})"
  arg_kinds: [object_reference, topic, ignored]
  return_kind: void
SayTo/4:
  papyrus: "Fusion:Geck.SayToActor({self}, {arg1}, {arg0})"
  arg_kinds: [object_reference, topic, ignored, ignored]
  return_kind: void
Say/1:
  papyrus: "Fusion:Geck.SayToActor({self}, {arg0}, None)"
  arg_kinds: [topic]
  return_kind: void
Say/2:
  papyrus: "Fusion:Geck.SayToActor({self}, {arg0}, None)"
  arg_kinds: [topic, ignored]
  return_kind: void
Say/3:
  papyrus: "Fusion:Geck.SayToActor({self}, {arg0}, None)"
  arg_kinds: [topic, ignored, ignored]
  return_kind: void
Say/4:
  papyrus: "Fusion:Geck.SayToActor({self}, {arg0}, None)"
  arg_kinds: [topic, ignored, ignored, ignored]
  return_kind: void
AddPerk/1:
  papyrus: "({self} as Actor).AddPerk({arg0})"
  arg_kinds: [perk]
  return_kind: void
AddPerk/2:
  papyrus: "({self} as Actor).AddPerk({arg0})"
  arg_kinds: [perk, ignored]
  return_kind: void
RemovePerk:
  papyrus: "({self} as Actor).RemovePerk({arg0})"
  arg_kinds: [perk]
  return_kind: void
Activate/1:
  papyrus: "{self}.Activate({arg0}, true)"
  arg_kinds: [object_reference]
  return_kind: void
Activate/2:
  papyrus: "{self}.Activate({arg0}, {arg1} == 0)"
  arg_kinds: [object_reference, int]
  return_kind: void
Unlock:
  papyrus: "{self}.Unlock()"
  arg_kinds: []
  return_kind: void
Lock/0:
  papyrus: "{self}.Lock()"
  arg_kinds: []
  return_kind: void
Lock/1:
  papyrus: "{self}.Lock()"
  arg_kinds: [ignored]
  return_kind: void
Lock/2:
  papyrus: "{self}.Lock()"
  arg_kinds: [ignored, ignored]
  return_kind: void
SetEnemy/2:
  papyrus: "{arg0}.SetEnemy({arg1})"
  arg_kinds: [faction, faction]
  return_kind: void
SetEnemy/3:
  papyrus: "{arg0}.SetEnemy({arg1}, {arg2} != 0)"
  arg_kinds: [faction, faction, int]
  return_kind: void
SetEnemy/4:
  papyrus: "{arg0}.SetEnemy({arg1}, {arg2} != 0, {arg3} != 0)"
  arg_kinds: [faction, faction, int, int]
  return_kind: void
SetAlly/2:
  papyrus: "{arg0}.SetAlly({arg1}, true, true)"
  arg_kinds: [faction, faction]
  return_kind: void
SetAlly/4:
  papyrus: "{arg0}.SetAlly({arg1}, {arg2} == 0, {arg3} == 0)"
  arg_kinds: [faction, faction, int, int]
  return_kind: void
SetAlly/3:
  papyrus: "{arg0}.SetAlly({arg1}, {arg2} == 0, true)"
  arg_kinds: [faction, faction, int]
  return_kind: void
MoveToFade/1:
  papyrus: "{self}.MoveTo({arg0})"
  arg_kinds: [object_reference]
  return_kind: void
MoveToFade/2:
  papyrus: "{self}.MoveTo({arg0})"
  arg_kinds: [object_reference, ignored]
  return_kind: void
MoveTo/2:
  papyrus: "{self}.MoveTo({arg0}, {arg1})"
  arg_kinds: [object_reference, float]
  return_kind: void
MoveTo/3:
  papyrus: "{self}.MoveTo({arg0}, {arg1}, {arg2})"
  arg_kinds: [object_reference, float, float]
  return_kind: void
MoveTo/4:
  papyrus: "{self}.MoveTo({arg0}, {arg1}, {arg2}, {arg3})"
  arg_kinds: [object_reference, float, float, float]
  return_kind: void
Look/2:
  papyrus: "({self} as Actor).SetLookAt({arg0}, {arg1} != 0)"
  arg_kinds: [object_reference, int]
  return_kind: void
StopLook/1:
  papyrus: "({self} as Actor).ClearLookAt()"
  arg_kinds: [ignored]
  return_kind: void
SetPCEnemyOfFaction/2:
  papyrus: "{arg0}.SetPlayerEnemy({arg1} != 0)"
  arg_kinds: [faction, int]
  return_kind: void
EvaluatePackage/1:
  papyrus: "Fusion:Geck.EvaluatePackage({self} as Actor)"
  arg_kinds: [ignored]
  return_kind: void
Unlock/1:
  papyrus: "{self}.Unlock()"
  arg_kinds: [ignored]
  return_kind: void
RemovePerk/2:
  papyrus: "({self} as Actor).RemovePerk({arg0})"
  arg_kinds: [perk, ignored]
  return_kind: void
ResurrectActor/0:
  papyrus: "({self} as Actor).Resurrect()"
  arg_kinds: []
  return_kind: void
ResurrectActor/1:
  papyrus: "({self} as Actor).Resurrect()"
  arg_kinds: [ignored]
  return_kind: void
ShowBarterMenu/0:
  papyrus: "({self} as Actor).ShowBarterMenu()"
  arg_kinds: []
  return_kind: void
ShowBarterMenu/1:
  papyrus: "({self} as Actor).ShowBarterMenu()"
  arg_kinds: [ignored]
  return_kind: void
ResetAI:
  papyrus: "({self} as Actor).EvaluatePackage(true)"
  arg_kinds: []
  return_kind: void
GetRandomPercent:
  papyrus: "Utility.RandomInt(0, 99)"
  arg_kinds: []
  return_kind: int
Look:
  papyrus: "({self} as Actor).SetLookAt({arg0})"
  arg_kinds: [object_reference]
  return_kind: void
StopLook:
  papyrus: "({self} as Actor).ClearLookAt()"
  arg_kinds: []
  return_kind: void
PlaceLeveledActorAtMe/1:
  papyrus: "{self}.PlaceAtMe({arg0})"
  arg_kinds: [formkey]
  return_kind: void
PlaceLeveledActorAtMe/2:
  papyrus: "{self}.PlaceAtMe({arg0})"
  arg_kinds: [formkey, ignored]
  return_kind: void
PlaceAtMe/2:
  papyrus: "{self}.PlaceAtMe({arg0}, {arg1} as Int)"
  arg_kinds: [formkey, int]
  return_kind: object_reference
PlaceAtMe/4:
  papyrus: "{self}.PlaceAtMe({arg0}, {arg1} as Int)"
  arg_kinds: [formkey, int, ignored, ignored]
  return_kind: object_reference
AddItemHealthPercent/3:
  papyrus: "{self}.AddItem({arg0}, {arg1} as Int)"
  arg_kinds: [formkey, int, ignored]
  return_kind: void
AddItemHealthPercent/4:
  papyrus: "{self}.AddItem({arg0}, {arg1} as Int, {arg3} != 0)"
  arg_kinds: [formkey, int, ignored, int]
  return_kind: void
AddItem/3:
  papyrus: "{self}.AddItem({arg0}, {arg1} as Int, {arg2} != 0)"
  arg_kinds: [formkey, int, int]
  return_kind: void
RemoveItem/3:
  papyrus: "{self}.RemoveItem({arg0}, {arg1} as Int, {arg2} != 0)"
  arg_kinds: [formkey, int, int]
  return_kind: void
RemoveAllItems/0:
  papyrus: "{self}.RemoveAllItems()"
  arg_kinds: []
  return_kind: void
RemoveAllItems/1:
  papyrus: "{self}.RemoveAllItems({arg0})"
  arg_kinds: [object_reference]
  return_kind: void
RemoveAllItems/2:
  papyrus: "{self}.RemoveAllItems({arg0}, {arg1} != 0)"
  arg_kinds: [object_reference, int]
  return_kind: void
# GECK takes two parameters and compiles a third out (`RemoveAllItems Player 0 1`).
RemoveAllItems/3:
  papyrus: "{self}.RemoveAllItems({arg0}, {arg1} != 0)"
  arg_kinds: [object_reference, int, ignored]
  return_kind: void
# Matches by name: `Vault101` is every cell whose EditorID starts so, and some cells ("RC") only exist to be named.
GetInCell:
  papyrus: "Fusion:Geck.GetInCell({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: bool
SetPlayerTeammate:
  papyrus: "({self} as Actor).SetPlayerTeammate({arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
EquipItem/1:
  papyrus: "({self} as Actor).EquipItem({arg0})"
  arg_kinds: [formkey]
  return_kind: void
EquipItem/2:
  papyrus: "({self} as Actor).EquipItem({arg0}, {arg1} != 0)"
  arg_kinds: [formkey, int]
  return_kind: void
EquipItem/3:
  papyrus: "({self} as Actor).EquipItem({arg0}, {arg1} != 0, {arg2} != 0)"
  arg_kinds: [formkey, int, int]
  return_kind: void
ShowMap/1:
  papyrus: "{arg0}.AddToMap()"
  arg_kinds: [object_reference]
  return_kind: void
ShowMap/2:
  papyrus: "{arg0}.AddToMap({arg1} != 0)"
  arg_kinds: [object_reference, int]
  return_kind: void
StopCombat/1:
  papyrus: "({self} as Actor).StopCombat()"
  arg_kinds: [ignored]
  return_kind: void
Enable/1:
  papyrus: "{self}.Enable({arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
Disable/1:
  papyrus: "{self}.Disable({arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
Resurrect/0:
  papyrus: "({self} as Actor).Resurrect()"
  arg_kinds: []
  return_kind: void
Resurrect/1:
  papyrus: "({self} as Actor).Resurrect()"
  arg_kinds: [ignored]
  return_kind: void
SetEssential:
  papyrus: "({arg0} as ActorBase).SetEssential({arg1} != 0)"
  arg_kinds: [formkey, int]
  return_kind: void
SetCombatStyle:
  papyrus: "({self} as Actor).SetCombatStyle({arg0} as CombatStyle)"
  arg_kinds: [formkey]
  return_kind: void
SetOwnership/0:
  papyrus: "{self}.SetActorOwner(Game.GetPlayer().GetActorBase())"
  arg_kinds: []
  return_kind: void
Autosave:
  papyrus: "Game.RequestAutoSave()"
  arg_kinds: []
  return_kind: void
IgnoreFriendlyHits/1:
  papyrus: "{self}.IgnoreFriendlyHits({arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
ResetHealth:
  papyrus: "({self} as Actor).ResetHealthAndLimbs()"
  arg_kinds: []
  return_kind: void
ApplyImageSpaceModifier:
  papyrus: "({arg0} as ImageSpaceModifier).Apply()"
  arg_kinds: [formkey]
  return_kind: void
IMOD:
  papyrus: "({arg0} as ImageSpaceModifier).Apply()"
  arg_kinds: [formkey]
  return_kind: void
RemoveImageSpaceModifier:
  papyrus: "({arg0} as ImageSpaceModifier).Remove()"
  arg_kinds: [formkey]
  return_kind: void
Abs:
  papyrus: "Math.Abs({arg0})"
  arg_kinds: [float]
  return_kind: float
# JIP LN's fast trig takes degrees, as Papyrus Math does.
fSin:
  papyrus: "Math.Sin({arg0})"
  arg_kinds: [float]
  return_kind: float
fCos:
  papyrus: "Math.Cos({arg0})"
  arg_kinds: [float]
  return_kind: float
fTan:
  papyrus: "Math.Tan({arg0})"
  arg_kinds: [float]
  return_kind: float
# shortcut: a second argument is read as the inverse flag (`fsin RatioDist 1`, `ftan tanZAngle 1` in The Frontier take
# ratios); current JIP takes one argument, so a 0 flag would be wrong here. Upgrade if a mod passes a variable flag.
fSin/2:
  papyrus: "Math.asin({arg0})"
  arg_kinds: [float, ignored]
  return_kind: float
fCos/2:
  papyrus: "Math.acos({arg0})"
  arg_kinds: [float, ignored]
  return_kind: float
fTan/2:
  papyrus: "Math.atan({arg0})"
  arg_kinds: [float, ignored]
  return_kind: float
# xNVSE integer bit operations: F4SE Math has the same natives.
LogicalAnd:
  papyrus: "Math.LogicalAnd({arg0}, {arg1})"
  arg_kinds: [int, int]
  return_kind: int
LogicalOr:
  papyrus: "Math.LogicalOr({arg0}, {arg1})"
  arg_kinds: [int, int]
  return_kind: int
LogicalXor:
  papyrus: "Math.LogicalXor({arg0}, {arg1})"
  arg_kinds: [int, int]
  return_kind: int
LogicalNot:
  papyrus: "Math.LogicalNot({arg0})"
  arg_kinds: [int]
  return_kind: int
LeftShift:
  papyrus: "Math.LeftShift({arg0}, {arg1})"
  arg_kinds: [int, int]
  return_kind: int
RightShift:
  papyrus: "Math.RightShift({arg0}, {arg1})"
  arg_kinds: [int, int]
  return_kind: int
GetQuestRunning:
  papyrus: "({arg0}.IsRunning() as Int)"
  arg_kinds: [quest]
  return_kind: int
GetQuestCompleted:
  papyrus: "({arg0}.IsCompleted() as Int)"
  arg_kinds: [quest]
  return_kind: int
GetInFaction:
  papyrus: "(({self} as Actor).IsInFaction({arg0}) as Int)"
  arg_kinds: [faction]
  return_kind: int
HasPerk:
  papyrus: "(({self} as Actor).HasPerk({arg0}) as Int)"
  arg_kinds: [perk]
  return_kind: int
GetCurrentTime:
  papyrus: "((Utility.GetCurrentGameTime() - Math.Floor(Utility.GetCurrentGameTime())) * 24.0)"
  arg_kinds: []
  return_kind: float
GetActionRef:
  papyrus: "akActionRef"
  arg_kinds: []
  return_kind: object_reference
# GetActionRef's GECK short name (The Frontier's aatfArcPoonChainEffect03 SCDA: opcode 0x10CD).
GetAR:
  papyrus: "akActionRef"
  arg_kinds: []
  return_kind: object_reference
GetLinkedRef:
  papyrus: "{self}.GetLinkedRef()"
  arg_kinds: []
  return_kind: object_reference
GetDisabled:
  papyrus: "({self}.IsDisabled() as Int)"
  arg_kinds: []
  return_kind: int
GetLocked:
  papyrus: "({self}.IsLocked() as Int)"
  arg_kinds: []
  return_kind: int
GetOpenState:
  papyrus: "{self}.GetOpenState()"
  arg_kinds: []
  return_kind: int
SetOpenState:
  papyrus: "{self}.SetOpen({arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
GetDestroyed:
  papyrus: "({self}.IsDestroyed() as Int)"
  arg_kinds: []
  return_kind: int
GetDestructionStage:
  papyrus: "{self}.GetCurrentDestructionStage()"
  arg_kinds: []
  return_kind: int
GetContainer:
  papyrus: "{self}.GetContainer()"
  arg_kinds: []
  return_kind: object_reference
GetPlayerTeammate:
  papyrus: "(({self} as Actor).IsPlayerTeammate() as Int)"
  arg_kinds: []
  return_kind: int
Activate/0:
  papyrus: "{self}.Activate(akActionRef, true)"
  arg_kinds: []
  return_kind: void
PlaceAtMe/3:
  papyrus: "{self}.PlaceAtMe({arg0}, {arg1} as Int)"
  arg_kinds: [formkey, int, ignored]
  return_kind: object_reference
PlaySound:
  papyrus: "({arg0} as Sound).Play(Game.GetPlayer())"
  arg_kinds: [formkey]
  return_kind: int
CastImmediateOnSelf:
  papyrus: "({arg0} as Spell).Cast({self}, {self})"
  arg_kinds: [formkey]
  return_kind: void
CIOS:
  papyrus: "({arg0} as Spell).Cast({self}, {self})"
  arg_kinds: [formkey]
  return_kind: void
PushActorAway:
  papyrus: "{self}.PushActorAway({arg0} as Actor, {arg1})"
  arg_kinds: [object_reference, float]
  return_kind: void
UnequipItem/1:
  papyrus: "({self} as Actor).UnequipItem({arg0})"
  arg_kinds: [formkey]
  return_kind: void
UnequipItem/2:
  papyrus: "({self} as Actor).UnequipItem({arg0}, {arg1} != 0)"
  arg_kinds: [formkey, int]
  return_kind: void
UnequipItem/3:
  papyrus: "({self} as Actor).UnequipItem({arg0}, {arg1} != 0, {arg2} != 0)"
  arg_kinds: [formkey, int, int]
  return_kind: void
PlayGroup:
  papyrus: "{self}.PlayGamebryoAnimation({arg0}, {arg1} != 0)"
  arg_kinds: [anim_group, int]
  return_kind: void
ShowMessage:
  expansion: "B21ButtonPressed = {arg0}.Show()"
  arg_kinds: [message]
  return_kind: void
# shortcut: a `set x to GetButtonPressed` consumes the button as GECK does; a condition that reads
# GetButtonPressed directly sees it until the next set or ShowMessage.
GetButtonPressed:
  papyrus: "B21ButtonPressed"
  arg_kinds: []
  return_kind: int
RemoveMe/0:
  papyrus: "{self}.GetContainer().RemoveItem({self}, 1, true)"
  arg_kinds: []
  return_kind: void
RemoveMe/1:
  papyrus: "{self}.GetContainer().RemoveItem({self}, 1, true, {arg0})"
  arg_kinds: [object_reference]
  return_kind: void
GetIsReference:
  papyrus: "({self} == {arg0})"
  arg_kinds: [object_reference]
  return_kind: bool
GetIsCurrentPackage:
  papyrus: "(({self} as Actor).GetCurrentPackage() == {arg0})"
  arg_kinds: [package]
  return_kind: bool
ShowWarning:
  papyrus: "Debug.Trace({arg0}, 1)"
  arg_kinds: [string]
  return_kind: void
FireWeapon:
  papyrus: "({arg0} as Weapon).Fire({self})"
  arg_kinds: [formkey]
  return_kind: void
IsSneaking:
  papyrus: "({self} as Actor).IsSneaking()"
  arg_kinds: []
  return_kind: bool
GetPos:
  papyrus: "{self}.GetPosition{arg0}()"
  arg_kinds: [axis]
  return_kind: float
GetAngle:
  papyrus: "{self}.GetAngle{arg0}()"
  arg_kinds: [axis]
  return_kind: float
ShowMessage/2:
  expansion: "B21ButtonPressed = {arg0}.Show({arg1})"
  arg_kinds: [message, float]
  return_kind: void
ShowMessage/3:
  expansion: "B21ButtonPressed = {arg0}.Show({arg1}, {arg2})"
  arg_kinds: [message, float, float]
  return_kind: void
ShowMessage/4:
  expansion: "B21ButtonPressed = {arg0}.Show({arg1}, {arg2}, {arg3})"
  arg_kinds: [message, float, float, float]
  return_kind: void
ShowMessage/5:
  expansion: "B21ButtonPressed = {arg0}.Show({arg1}, {arg2}, {arg3}, {arg4})"
  arg_kinds: [message, float, float, float, float]
  return_kind: void
ShowMessage/6:
  expansion: "B21ButtonPressed = {arg0}.Show({arg1}, {arg2}, {arg3}, {arg4}, {arg5})"
  arg_kinds: [message, float, float, float, float, float]
  return_kind: void
ShowMessage/7:
  expansion: "B21ButtonPressed = {arg0}.Show({arg1}, {arg2}, {arg3}, {arg4}, {arg5}, {arg6})"
  arg_kinds: [message, float, float, float, float, float, float]
  return_kind: void
ShowMessage/8:
  expansion: "B21ButtonPressed = {arg0}.Show({arg1}, {arg2}, {arg3}, {arg4}, {arg5}, {arg6}, {arg7})"
  arg_kinds: [message, float, float, float, float, float, float, float]
  return_kind: void
ShowMessage/9:
  expansion: "B21ButtonPressed = {arg0}.Show({arg1}, {arg2}, {arg3}, {arg4}, {arg5}, {arg6}, {arg7}, {arg8})"
  arg_kinds: [message, float, float, float, float, float, float, float, float]
  return_kind: void
# FO4 Message.Show takes nine values, as the GECK.
ShowMessage/10:
  expansion: "B21ButtonPressed = {arg0}.Show({arg1}, {arg2}, {arg3}, {arg4}, {arg5}, {arg6}, {arg7}, {arg8}, {arg9})"
  arg_kinds: [message, float, float, float, float, float, float, float, float, float]
  return_kind: void
# FO4 Sound.Play has no counterpart for the GECK's optional second argument.
PlaySound/2:
  papyrus: "({arg0} as Sound).Play(Game.GetPlayer())"
  arg_kinds: [formkey, ignored]
  return_kind: int
ShowWarning/2:
  papyrus: "Debug.Trace({arg0}, 1)"
  arg_kinds: [string, ignored]
  return_kind: void
DamageObject:
  papyrus: "{self}.DamageObject({arg0})"
  arg_kinds: [float]
  return_kind: void
Do:
  papyrus: "{self}.DamageObject({arg0})"
  arg_kinds: [float]
  return_kind: void
RIMOD:
  papyrus: "({arg0} as ImageSpaceModifier).Remove()"
  arg_kinds: [formkey]
  return_kind: void
GetDeadCount:
  papyrus: "({arg0} as ActorBase).GetDeadCount()"
  arg_kinds: [formkey]
  return_kind: int
SetActorsAI:
  papyrus: "({self} as Actor).EnableAI({arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
PurgeCellBuffers:
  papyrus: "Fusion:Geck.PurgeCellBuffers()"
  arg_kinds: []
  return_kind: void
PCB:
  papyrus: "Fusion:Geck.PurgeCellBuffers()"
  arg_kinds: []
  return_kind: void
AddAchievement:
  papyrus: "Fusion:Geck.AddAchievement({arg0})"
  arg_kinds: [int]
  return_kind: void
SetPCCanUsePowerArmor:
  rewrite: comment_out
  reason: "FO4 power armor needs no training (the PowerArmorTraining perk's gate entry is converted away)"
"#;

/// Gates the natives that need `Fusion/Geck.pex`, `B21_LotW_Script.pex` (radio) and `B21_LotW_Minigames.pex` (Caravan,
/// casino games); off, these GECK calls stay receipts.
pub const LEGENDS_SCRIPT_NATIVES_ENABLED: bool = true;

/// GECK functions FO4 Papyrus lacks, lowered to `Fusion:Geck` under their GECK names, or to B21_LegendsOfTheWasteland for
/// the radio and companions.
const LEGENDS_SCRIPT_NATIVES: &str = r#"
DisablePlayerControls:
  papyrus: "Fusion:Geck.DisablePlayerControls({arg0} != 0, {arg1} != 0, {arg2} != 0, {arg3} != 0, {arg4} != 0, {arg5} != 0, {arg6} != 0)"
  arg_kinds: [int, int, int, int, int, int, int]
  defaults: [1, 1, 1, 1, 0, 0, 0]
  return_kind: void
EnablePlayerControls:
  papyrus: "Fusion:Geck.EnablePlayerControls({arg0} != 0, {arg1} != 0, {arg2} != 0, {arg3} != 0, {arg4} != 0, {arg5} != 0, {arg6} != 0)"
  arg_kinds: [int, int, int, int, int, int, int]
  defaults: [1, 1, 1, 1, 1, 1, 1]
  return_kind: void
EnableFastTravel:
  papyrus: "Fusion:Geck.EnableFastTravel({arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
EnableFastTravel/2:
  papyrus: "Fusion:Geck.EnableFastTravel({arg0} != 0)"
  arg_kinds: [int, ignored]
  return_kind: void
EnableFastTravel/3:
  papyrus: "Fusion:Geck.EnableFastTravel({arg0} != 0)"
  arg_kinds: [int, ignored, ignored]
  return_kind: void
AddScriptPackage:
  papyrus: "Fusion:Geck.AddScriptPackage({self} as Actor, {arg0})"
  arg_kinds: [package]
  return_kind: void
StartConversation/1:
  papyrus: "Fusion:Geck.StartConversation({self} as ObjectReference, {arg0} as Actor, None)"
  arg_kinds: [object_reference]
  return_kind: void
StartConversation/2:
  papyrus: "Fusion:Geck.StartConversation({self} as ObjectReference, {arg0} as Actor, {arg1})"
  arg_kinds: [object_reference, topic]
  return_kind: void
StartConversation/3:
  papyrus: "Fusion:Geck.StartConversation({self} as ObjectReference, {arg0} as Actor, {arg1})"
  arg_kinds: [object_reference, topic, ignored]
  return_kind: void
StartConversation/4:
  papyrus: "Fusion:Geck.StartConversation({self} as ObjectReference, {arg0} as Actor, {arg1})"
  arg_kinds: [object_reference, topic, ignored, ignored]
  return_kind: void
StartConversation/5:
  papyrus: "Fusion:Geck.StartConversation({self} as ObjectReference, {arg0} as Actor, {arg1})"
  arg_kinds: [object_reference, topic, ignored, ignored, ignored]
  return_kind: void
StartConversation/6:
  papyrus: "Fusion:Geck.StartConversation({self} as ObjectReference, {arg0} as Actor, {arg1})"
  arg_kinds: [object_reference, topic, ignored, ignored, ignored, ignored]
  return_kind: void
IsAnimPlaying:
  papyrus: "Fusion:Geck.IsAnimPlaying({self}, \"\")"
  arg_kinds: []
  return_kind: bool
IsAnimPlaying/1:
  papyrus: "Fusion:Geck.IsAnimPlaying({self}, {arg0})"
  arg_kinds: [anim_group]
  return_kind: bool
GetTalkedToPC:
  papyrus: "Fusion:Geck.GetTalkedToPC({self} as Actor)"
  arg_kinds: []
  return_kind: bool
IgnoreCrime:
  papyrus: "Fusion:Geck.SetIgnoreCrime({self} as Actor, {arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
SetTalkingActivatorActor:
  papyrus: "Fusion:Geck.SetTalkingActivatorActor({self}, {arg0} as Actor)"
  arg_kinds: [formkey]
  return_kind: void
# No actor: the talking activator speaks with its own voice again.
SetTalkingActivatorActor/0:
  papyrus: "Fusion:Geck.SetTalkingActivatorActor({self}, None)"
  arg_kinds: []
  return_kind: void
# GECK UseWeapon Weapon Location Target Shots [Crouch HoldFire AlwaysHit DoNoDamage [TargetLocation]]; the
# defaults are FO4's Script::UseWeaponFunction parse defaults.
UseWeapon:
  papyrus: "Fusion:Geck.UseWeapon({self} as Actor, {arg0} as Weapon, {arg1}, {arg2}, {arg3}, {arg4} != 0, {arg5} != 0, {arg6} != 0, {arg7} != 0, None)"
  arg_kinds: [formkey, object_reference, object_reference, int, int, int, int, int]
  defaults: [1, 1, 0, 0]
  return_kind: void
UseWeapon/9:
  papyrus: "Fusion:Geck.UseWeapon({self} as Actor, {arg0} as Weapon, {arg1}, {arg2}, {arg3}, {arg4} != 0, {arg5} != 0, {arg6} != 0, {arg7} != 0, {arg8})"
  arg_kinds: [formkey, object_reference, object_reference, int, int, int, int, int, object_reference]
  return_kind: void
SetQuestDelay:
  papyrus: "Fusion:Geck.SetQuestDelay({arg0}, {arg1})"
  arg_kinds: [quest, float]
  return_kind: void
# GECK RemoveAllTypedItems Target [RetainOwnership RemoveQuestItems FormType [ExceptionList]]; FormType 0 is every type.
RemoveAllTypedItems:
  papyrus: "Fusion:Geck.RemoveAllTypedItems({self}, {arg0}, {arg1} != 0, {arg2} != 0, {arg3}, None)"
  arg_kinds: [object_reference, int, int, int]
  defaults: [0, 0, 0]
  return_kind: void
RemoveAllTypedItems/5:
  papyrus: "Fusion:Geck.RemoveAllTypedItems({self}, {arg0}, {arg1} != 0, {arg2} != 0, {arg3}, {arg4} as FormList)"
  arg_kinds: [object_reference, int, int, int, formkey]
  return_kind: void
RemoveScriptPackage/0:
  papyrus: "Fusion:Geck.RemoveScriptPackage({self} as Actor, None)"
  arg_kinds: []
  return_kind: void
RemoveScriptPackage/1:
  papyrus: "Fusion:Geck.RemoveScriptPackage({self} as Actor, {arg0})"
  arg_kinds: [package]
  return_kind: void
IsSpellTarget:
  papyrus: "Fusion:Geck.IsSpellTarget({self} as Actor, {arg0})"
  arg_kinds: [formkey]
  return_kind: bool
IsCombatTarget:
  papyrus: "Fusion:Geck.IsCombatTarget({self} as Actor, {arg0} as Actor)"
  arg_kinds: [object_reference]
  return_kind: bool
IsCurrentFurnitureRef:
  papyrus: "Fusion:Geck.IsCurrentFurnitureRef({self} as Actor, {arg0})"
  arg_kinds: [object_reference]
  return_kind: bool
ModPCMiscStat:
  papyrus: "Fusion:Geck.ModPCMiscStat({arg0}, {arg1})"
  arg_kinds: [string, int]
  defaults: [1]
  return_kind: void
SetOwnership/1:
  papyrus: "Fusion:Geck.SetOwnership({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: void
SetAngle:
  papyrus: "Fusion:Geck.SetAngle({self}, \"{arg0}\", {arg1})"
  arg_kinds: [axis, float]
  return_kind: void
SetPos:
  papyrus: "Fusion:Geck.SetPos({self}, \"{arg0}\", {arg1})"
  arg_kinds: [axis, float]
  return_kind: void
SetBroadcastState:
  papyrus: "B21_LotW_Script.SetBroadcastState({self}, {arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
# Converted companions (conv_rules_legacy companions.rs) join FO4's Followers; any other actor is a plain teammate.
SetPlayerTeammate:
  papyrus: "B21_LotW_Companions.SetPlayerTeammate({self} as Actor, {arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
# GECK AddPerk Perk ForTeammates: with the flag (FNV CompanionSuite) the perk goes to the player's teammates.
AddPerk/2:
  papyrus: "B21_LotW_Companions.AddPerk({self} as Actor, {arg0}, {arg1})"
  arg_kinds: [perk, int]
  return_kind: void
# GECK OpenTeammateContainer: the companion's trade menu.
OpenTeammateContainer/0:
  papyrus: "({self} as Actor).OpenInventory(true)"
  arg_kinds: []
  return_kind: void
OpenTeammateContainer/1:
  papyrus: "({self} as Actor).OpenInventory(true)"
  arg_kinds: [ignored]
  return_kind: void
# GECK SetNPCRadio OnOff [StationRef]
SetNPCRadio/1:
  papyrus: "B21_LotW_Script.SetNPCRadio({self}, {arg0} != 0, None)"
  arg_kinds: [int]
  return_kind: void
SetNPCRadio/2:
  papyrus: "B21_LotW_Script.SetNPCRadio({self}, {arg0} != 0, {arg1})"
  arg_kinds: [int, object_reference]
  return_kind: void
# GECK StationRef.StartRadioConversation [Topic]; BACUP's radio fixup emits the scene each call starts.
StartRadioConversation/0:
  papyrus: "B21_LotW_Script.StartRadioConversation({self}, None)"
  arg_kinds: []
  return_kind: void
StartRadioConversation/1:
  papyrus: "B21_LotW_Script.StartRadioConversation({self}, {arg0})"
  arg_kinds: [topic]
  return_kind: void
# Caravan and the casino games (B21_LotW_Minigames); the converted CDCK decks and CSNO casinos are FormLists.
# `ref.ShowCaravanMenu Deck Difficulty MaxBetPercent`: ref is the opponent.
ShowCaravanMenu:
  papyrus: "B21_LotW_Minigames.ShowCaravanMenu({self}, {arg0} as FormList, {arg1}, {arg2})"
  arg_kinds: [formkey, int, float]
  return_kind: void
crvn:
  papyrus: "B21_LotW_Minigames.ShowCaravanMenu({self}, {arg0} as FormList, {arg1}, {arg2})"
  arg_kinds: [formkey, int, float]
  return_kind: void
# On a card's own script (CardAddToPlayerScript): the card joins the player's Caravan collection.
AddCardToPlayer:
  papyrus: "B21_LotW_Minigames.AddCardToPlayer({self}.GetBaseObject())"
  arg_kinds: []
  return_kind: void
# `ShowBlackJackMenuParams Casino MinBet MaxBet MaxWinnings` (0 = the casino's own limit).
ShowBlackJackMenuParams:
  papyrus: "B21_LotW_Minigames.ShowBlackjackMenu({arg0} as FormList, {arg1}, {arg2}, {arg3})"
  arg_kinds: [formkey, int, int, int]
  return_kind: void
ShowRouletteMenuParams:
  papyrus: "B21_LotW_Minigames.ShowRouletteMenu({arg0} as FormList, {arg1}, {arg2}, {arg3})"
  arg_kinds: [formkey, int, int, int]
  return_kind: void
ShowSlotMachineMenuParams:
  papyrus: "B21_LotW_Minigames.ShowSlotMachineMenu({arg0} as FormList, {arg1}, {arg2}, {arg3})"
  arg_kinds: [formkey, int, int, int]
  return_kind: void
GetCasinoWinningsLevel:
  papyrus: "B21_LotW_Minigames.GetCasinoWinningsLevel({arg0} as FormList)"
  arg_kinds: [formkey]
  return_kind: int
"#;

/// GECK calls FO4 Papyrus has no form of, lowered to `Fusion:Geck` under their GECK names. Most run FO4's own
/// implementation of the same script command, which keeps the GECK parameters: `Eval` calls its condition function, `Run`
/// compiles the line as the console does. Getters compared against GECK numbers keep FO4's numbering where it matches.
const LEGENDS_GECK_FUNCTIONS: &str = r#"
IsPlayerInRegion:
  papyrus: "Fusion:Geck.IsPlayerInRegion({arg0})"
  arg_kinds: [formkey]
  return_kind: bool
GetMapMarkerVisible:
  papyrus: "Fusion:Geck.GetMapMarkerVisible({self})"
  arg_kinds: []
  return_kind: int
GetCurrentAIProcedure:
  papyrus: "Fusion:Geck.GetCurrentAIProcedure({self})"
  arg_kinds: []
  return_kind: int
GetCurrentAIPackage:
  papyrus: "Fusion:Geck.GetCurrentAIPackage({self})"
  arg_kinds: []
  return_kind: int
IsOwner:
  papyrus: "Fusion:Geck.IsOwner({self})"
  arg_kinds: []
  return_kind: bool
IsOwner/1:
  papyrus: "Fusion:Geck.IsOwner({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: bool
GetDayOfWeek:
  papyrus: "Fusion:Geck.GetDayOfWeek()"
  arg_kinds: []
  return_kind: int
GetInZone:
  papyrus: "Fusion:Geck.GetInZone({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: bool
IsIdlePlaying:
  papyrus: "Fusion:Geck.IsIdlePlaying({self})"
  arg_kinds: []
  return_kind: bool
IsInCriticalStage:
  papyrus: "Fusion:Geck.IsInCriticalStage({self}, {arg0})"
  arg_kinds: [crit_stage]
  return_kind: bool
IsGoreDisabled:
  papyrus: "Fusion:Geck.IsGoreDisabled()"
  arg_kinds: []
  return_kind: bool
GetIsCreatureType:
  papyrus: "Fusion:Geck.GetIsCreatureType({self}, {arg0} as Int)"
  arg_kinds: [int]
  return_kind: bool
GetRestrained:
  papyrus: "Fusion:Geck.GetRestrained({self})"
  arg_kinds: []
  return_kind: bool
GetShouldAttack:
  papyrus: "Fusion:Geck.GetShouldAttack({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: bool
HasBeenEaten:
  papyrus: "Fusion:Geck.HasBeenEaten({self})"
  arg_kinds: []
  return_kind: bool
IsPlayerMovingIntoNewSpace:
  papyrus: "Fusion:Geck.IsPlayerMovingIntoNewSpace()"
  arg_kinds: []
  return_kind: bool
GetKnockedState:
  papyrus: "Fusion:Geck.GetKnockedState({self})"
  arg_kinds: []
  return_kind: int
IsPC1stPerson:
  papyrus: "Fusion:Geck.IsPC1stPerson()"
  arg_kinds: []
  return_kind: bool
pc1st:
  papyrus: "Fusion:Geck.IsPC1stPerson()"
  arg_kinds: []
  return_kind: bool
GetKillingBlowLimb:
  papyrus: "Fusion:Geck.GetKillingBlowLimb({self})"
  arg_kinds: []
  return_kind: int
IsPCSleeping:
  papyrus: "Fusion:Geck.IsPCSleeping()"
  arg_kinds: []
  return_kind: bool
IsPlayerActionActive:
  papyrus: "Fusion:Geck.IsPlayerActionActive({arg0} as Int)"
  arg_kinds: [int]
  return_kind: bool
GetFriendHit:
  papyrus: "Fusion:Geck.GetFriendHit({self})"
  arg_kinds: []
  return_kind: int
GetVATSMode:
  papyrus: "Fusion:Geck.GetVATSMode()"
  arg_kinds: []
  return_kind: int
GetCauseofDeath:
  papyrus: "Fusion:Geck.GetCauseofDeath({self})"
  arg_kinds: []
  return_kind: int
GetHitLocation:
  papyrus: "Fusion:Geck.GetHitLocation({self})"
  arg_kinds: []
  return_kind: int
GetIsCreature:
  papyrus: "Fusion:Geck.GetIsCreature({self})"
  arg_kinds: []
  return_kind: bool
GetLastPlayerAction:
  papyrus: "Fusion:Geck.GetLastPlayerAction()"
  arg_kinds: []
  return_kind: int
IsCurrentFurnitureObj:
  papyrus: "Fusion:Geck.IsCurrentFurnitureObj({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: bool
GetWeaponAnimType:
  papyrus: "Fusion:Geck.GetWeaponAnimType({self} as Actor)"
  arg_kinds: []
  return_kind: int
SetActorFullName:
  papyrus: "Fusion:Geck.SetActorFullName({self}, {arg0})"
  arg_kinds: [message]
  return_kind: void
ClearOwnership:
  papyrus: "Fusion:Geck.ClearOwnership({self})"
  arg_kinds: []
  return_kind: void
ResetInventory:
  papyrus: "Fusion:Geck.ResetInventory({self})"
  arg_kinds: []
  return_kind: void
SetCellImageSpace:
  papyrus: "Fusion:Geck.SetCellImageSpace({arg0}, {arg1})"
  arg_kinds: [formkey, formkey]
  return_kind: void
SetVATSTarget:
  papyrus: "Fusion:Geck.SetVATSTarget({self}, {arg0})"
  arg_kinds: [int]
  return_kind: void
SexChange:
  papyrus: "Fusion:Geck.SexChange({self})"
  arg_kinds: []
  return_kind: void
SexChange/1:
  papyrus: "Fusion:Geck.SexChange({self}, {arg0})"
  arg_kinds: [name]
  return_kind: void
SexChange/2:
  papyrus: "Fusion:Geck.SexChange({self}, {arg0}, {arg1})"
  arg_kinds: [name, int]
  return_kind: void
ForceFlee:
  papyrus: "Fusion:Geck.ForceFlee({self})"
  arg_kinds: []
  return_kind: void
Flee:
  papyrus: "Fusion:Geck.ForceFlee({self})"
  arg_kinds: []
  return_kind: void
ForceFlee/2:
  papyrus: "Fusion:Geck.ForceFlee({self}, {arg0}, {arg1})"
  arg_kinds: [formkey, object_reference]
  return_kind: void
Reset3DState:
  papyrus: "Fusion:Geck.Reset3DState({self})"
  arg_kinds: []
  return_kind: void
SetPackDuration:
  papyrus: "Fusion:Geck.SetPackDuration({self}, {arg0})"
  arg_kinds: [float]
  return_kind: void
SPDur:
  papyrus: "Fusion:Geck.SetPackDuration({self}, {arg0})"
  arg_kinds: [float]
  return_kind: void
SetItemValue:
  papyrus: "Fusion:Geck.SetItemValue({self}, {arg0})"
  arg_kinds: [int]
  return_kind: void
MatchRace:
  papyrus: "Fusion:Geck.MatchRace({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: void
MatchFaceGeometry:
  papyrus: "Fusion:Geck.MatchFaceGeometry({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: void
MatchFaceGeometry/2:
  papyrus: "Fusion:Geck.MatchFaceGeometry({self}, {arg0}, {arg1})"
  arg_kinds: [object_reference, name]
  return_kind: void
SetCellFullName:
  papyrus: "Fusion:Geck.SetCellFullName({arg0}, {arg1})"
  arg_kinds: [formkey, message]
  return_kind: void
SetGlobalTimeMultiplier:
  papyrus: "Fusion:Geck.SetGlobalTimeMultiplier({arg0})"
  arg_kinds: [float]
  return_kind: void
SetGlobalTimeMultiplier/2:
  papyrus: "Fusion:Geck.SetGlobalTimeMultiplier({arg0})"
  arg_kinds: [float, ignored]
  return_kind: void
sgtm:
  papyrus: "Fusion:Geck.SetGlobalTimeMultiplier({arg0})"
  arg_kinds: [float]
  return_kind: void
TriggerHitShader:
  papyrus: "Fusion:Geck.TriggerHitShader()"
  arg_kinds: []
  return_kind: void
TriggerHitShader/1:
  papyrus: "Fusion:Geck.TriggerHitShader({arg0})"
  arg_kinds: [float]
  return_kind: void
ths:
  papyrus: "Fusion:Geck.TriggerHitShader({arg0})"
  arg_kinds: [float]
  return_kind: void
SetLevel:
  papyrus: "Fusion:Geck.SetLevel({self}, {arg0})"
  arg_kinds: [int]
  return_kind: void
Rotate:
  papyrus: "Fusion:Geck.Rotate({self}, \"{arg0}\", {arg1})"
  arg_kinds: [axis, float]
  return_kind: void
SetAllVisible:
  papyrus: "Fusion:Geck.SetAllVisible({arg0})"
  arg_kinds: [int]
  return_kind: void
SetAllReachable:
  papyrus: "Fusion:Geck.SetAllReachable({arg0})"
  arg_kinds: [int]
  return_kind: void
SetLastExtDoorActivated:
  papyrus: "Fusion:Geck.SetLastExtDoorActivated({arg0})"
  arg_kinds: [object_reference]
  return_kind: void
SetPCSleepHours:
  papyrus: "Fusion:Geck.SetPCSleepHours({arg0})"
  arg_kinds: [int]
  return_kind: void
FadeSFX:
  papyrus: "Fusion:Geck.FadeSFX({arg0})"
  arg_kinds: [float]
  return_kind: void
FSFX:
  papyrus: "Fusion:Geck.FadeSFX({arg0})"
  arg_kinds: [float]
  return_kind: void
SetFactionReaction:
  papyrus: "Fusion:Geck.SetFactionReaction({arg0}, {arg1}, {arg2})"
  arg_kinds: [faction, faction, float]
  return_kind: void
SetZoneRespawns:
  papyrus: "Fusion:Geck.SetZoneRespawns({arg0}, {arg1})"
  arg_kinds: [formkey, int]
  return_kind: void
SetMinimalUse:
  papyrus: "Fusion:Geck.SetMinimalUse({self}, {arg0})"
  arg_kinds: [int]
  return_kind: void
SetNoAvoidance:
  papyrus: "Fusion:Geck.SetNoAvoidance({arg0})"
  arg_kinds: [int]
  return_kind: void
WakeUpPC:
  papyrus: "Fusion:Geck.WakeUpPC()"
  arg_kinds: []
  return_kind: void
WakeUpPC/1:
  papyrus: "Fusion:Geck.WakeUpPC({arg0})"
  arg_kinds: [int]
  return_kind: void
ClearActorsFactionsPlayerEnemyFlag:
  papyrus: "Fusion:Geck.ClearActorsFactionsPlayerEnemyFlag({self})"
  arg_kinds: []
  return_kind: void
PickIdle:
  papyrus: "Fusion:Geck.PickIdle({self})"
  arg_kinds: []
  return_kind: void
SetSceneIsComplex:
  papyrus: "Fusion:Geck.SetSceneIsComplex({arg0})"
  arg_kinds: [int]
  return_kind: void
StartMisterSandMan:
  papyrus: "Fusion:Geck.StartMisterSandMan({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: void
StopWaiting:
  papyrus: "Fusion:Geck.StopWaiting({self}, {arg0})"
  arg_kinds: [package]
  return_kind: void
Wait:
  papyrus: "Fusion:Geck.Wait({self}, {arg0})"
  arg_kinds: [package]
  return_kind: void
EnterTrigger:
  papyrus: "Fusion:Geck.EnterTrigger({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: void
AddTopic:
  papyrus: "Fusion:Geck.AddTopic({arg0})"
  arg_kinds: [topic]
  return_kind: void
# FO4 kept the GECK command, which needs the calling actor (Script::SendAssaultAlarmFunction returns without one).
SendAssaultAlarm/0:
  papyrus: "Fusion:Geck.SendAssaultAlarm({self})"
  arg_kinds: []
  return_kind: void
SendAssaultAlarm/2:
  papyrus: "Fusion:Geck.SendAssaultAlarm({self}, {arg0}, {arg1})"
  arg_kinds: [object_reference, faction]
  return_kind: void
SendAssaultAlarm/1:
  papyrus: "Fusion:Geck.SendAssaultAlarm({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: void
ModDisposition:
  papyrus: "Fusion:Geck.ModDisposition({self} as Actor, {arg0} as Actor, {arg1} as Int)"
  arg_kinds: [object_reference, int]
  return_kind: void
SetDisposition:
  papyrus: "Fusion:Geck.SetDisposition({self} as Actor, {arg0} as Actor, {arg1} as Int)"
  arg_kinds: [object_reference, int]
  return_kind: void
SetQuestObject:
  papyrus: "Fusion:Geck.SetQuestObject({arg0}, {arg1} != 0)"
  arg_kinds: [formkey, int]
  return_kind: void
# GECK SetSecuritronExpression Ref Face Expression (Police/Infantry/..., Neutral/Alert); SetSecExp is its alias.
SetSecuritronExpression:
  papyrus: "Fusion:Geck.SetSecuritronExpression({arg0}, {arg1}, {arg2})"
  arg_kinds: [object_reference, name, name]
  return_kind: void
SetSecExp:
  papyrus: "Fusion:Geck.SetSecuritronExpression({arg0}, {arg1}, {arg2})"
  arg_kinds: [object_reference, name, name]
  return_kind: void
DisableNavMesh:
  papyrus: "Fusion:Geck.DisableNavMesh({arg0})"
  arg_kinds: [formkey]
  return_kind: void
EnableNavMesh:
  papyrus: "Fusion:Geck.EnableNavMesh({arg0})"
  arg_kinds: [formkey]
  return_kind: void
SetNoActivationSound:
  papyrus: "Fusion:Geck.SetNoActivationSound({arg0})"
  arg_kinds: [formkey]
  return_kind: void
ClearNoActivationSound:
  papyrus: "Fusion:Geck.ClearNoActivationSound()"
  arg_kinds: []
  return_kind: void
SetCellOwnership:
  papyrus: "Fusion:Geck.SetCellOwnership({arg0} as Cell, None)"
  arg_kinds: [formkey]
  return_kind: void
SetCellOwnership/2:
  papyrus: "Fusion:Geck.SetCellOwnership({arg0} as Cell, {arg1})"
  arg_kinds: [formkey, formkey]
  return_kind: void
IncrementScriptedChallenge:
  papyrus: "Fusion:Geck.IncrementScriptedChallenge({arg0})"
  arg_kinds: [name]
  return_kind: void
UnlockChallenge:
  papyrus: "Fusion:Geck.UnlockChallenge({arg0})"
  arg_kinds: [name]
  return_kind: void
GetChallengeCompleted:
  papyrus: "Fusion:Geck.GetChallengeCompleted({arg0})"
  arg_kinds: [name]
  return_kind: bool
RemoveRecurringFromChallenge:
  papyrus: "Fusion:Geck.RemoveRecurringFromChallenge({arg0})"
  arg_kinds: [name]
  return_kind: void
rrfc:
  papyrus: "Fusion:Geck.RemoveRecurringFromChallenge({arg0})"
  arg_kinds: [name]
  return_kind: void
SetMerchantContainer:
  papyrus: "Fusion:Geck.SetMerchantContainer({self} as Actor, {arg0})"
  arg_kinds: [object_reference]
  return_kind: void
ShowSleepWaitMenu:
  papyrus: "Fusion:Geck.ShowSleepWaitMenu()"
  arg_kinds: [ignored]
  return_kind: void
ShowSleepWaitMenu/2:
  papyrus: "Fusion:Geck.ShowSleepWaitMenu()"
  arg_kinds: [ignored, ignored]
  return_kind: void
SwapTextureOnRef:
  papyrus: "Fusion:Geck.SwapTextureOnRef({arg0}, {arg1}, {arg2})"
  arg_kinds: [object_reference, string, string]
  return_kind: void
SwapTexture:
  papyrus: "Fusion:Geck.SwapTextureOnRef({arg0}, {arg1}, {arg2})"
  arg_kinds: [object_reference, string, string]
  return_kind: void
IsImageSpaceActive:
  papyrus: "Fusion:Geck.IsImageSpaceActive({arg0} as ImageSpaceModifier)"
  arg_kinds: [formkey]
  return_kind: bool
GetAnimAction:
  papyrus: "Fusion:Geck.GetAnimAction({self} as Actor)"
  arg_kinds: []
  return_kind: int
GetForceSneak:
  papyrus: "Fusion:Geck.GetForceSneak({self} as Actor)"
  arg_kinds: []
  return_kind: bool
GetParentRef:
  papyrus: "Fusion:Geck.GetParentRef({self})"
  arg_kinds: []
  return_kind: object_reference
ScriptEffectElapsedSeconds:
  papyrus: "Fusion:Geck.ScriptEffectElapsedSeconds(Self.GetTargetActor(), Self.GetBaseObject())"
  arg_kinds: []
  return_kind: float
SetInChargen:
  papyrus: "Fusion:Geck.SetInCharGen({arg0} != 0)"
  arg_kinds: [int]
  return_kind: void
GetInCharGen:
  papyrus: "Fusion:Geck.GetInCharGen()"
  arg_kinds: []
  return_kind: bool
IsPlayerTagSkill:
  papyrus: "Fusion:Geck.IsPlayerTagSkill({arg0})"
  arg_kinds: [actor_value]
  return_kind: bool
SetPlayerTagSkill:
  papyrus: "Fusion:Geck.SetPlayerTagSkill({arg0}, {arg1} != 0)"
  arg_kinds: [actor_value, int]
  return_kind: void
GetGameSetting:
  papyrus: "Fusion:Geck.GetGameSetting({arg0})"
  arg_kinds: [name]
  return_kind: float
GetGS:
  papyrus: "Fusion:Geck.GetGameSetting({arg0})"
  arg_kinds: [name]
  return_kind: float
Sin:
  papyrus: "Fusion:Geck.Sin({arg0}, false)"
  arg_kinds: [float]
  return_kind: float
Sin/2:
  papyrus: "Fusion:Geck.Sin({arg0}, {arg1} != 0)"
  arg_kinds: [float, int]
  return_kind: float
Tan:
  papyrus: "Fusion:Geck.Tan({arg0}, false)"
  arg_kinds: [float]
  return_kind: float
Tan/2:
  papyrus: "Fusion:Geck.Tan({arg0}, {arg1} != 0)"
  arg_kinds: [float, int]
  return_kind: float
PipboyRadio:
  papyrus: "B21_LotW_Script.PipboyRadio({arg0}, None)"
  arg_kinds: [name]
  return_kind: void
PipboyRadio/2:
  papyrus: "B21_LotW_Script.PipboyRadio({arg0}, {arg1})"
  arg_kinds: [name, object_reference]
  return_kind: void
prad:
  papyrus: "B21_LotW_Script.PipboyRadio({arg0}, None)"
  arg_kinds: [name]
  return_kind: void
ShowRecipeMenu/1:
  papyrus: "B21_LotW_Script.ShowRecipeMenu({arg0} as Keyword)"
  arg_kinds: [formkey]
  return_kind: void
GetBroadcastState:
  papyrus: "B21_LotW_Script.GetBroadcastState({self})"
  arg_kinds: []
  return_kind: bool
GetIgnoreCrime:
  papyrus: "Fusion:Geck.GetIgnoreCrime({self} as Actor)"
  arg_kinds: []
  return_kind: bool
# GECK functions no vanilla script calls (crates/conv_fnv_scripting/GECK_FUNCTION_COVERAGE.md).
GetActorAggroRadiusViolated:
  papyrus: "Fusion:Geck.GetActorAggroRadiusViolated({self})"
  arg_kinds: []
  return_kind: int
GetActorCrimePlayerEnemy:
  papyrus: "Fusion:Geck.GetActorCrimePlayerEnemy({self})"
  arg_kinds: []
  return_kind: int
GetActorsInHigh:
  papyrus: "Fusion:Geck.GetActorsInHigh({self})"
  arg_kinds: []
  return_kind: int
GetAttacked:
  papyrus: "Fusion:Geck.GetAttacked({self})"
  arg_kinds: []
  return_kind: int
GetCannibal:
  papyrus: "Fusion:Geck.GetCannibal({self})"
  arg_kinds: []
  return_kind: int
GetDefaultOpen:
  papyrus: "Fusion:Geck.GetDefaultOpen({self})"
  arg_kinds: []
  return_kind: int
GetGroupMemberCount:
  papyrus: "Fusion:Geck.GetGroupMemberCount({self})"
  arg_kinds: []
  return_kind: int
GetGroupTargetCount:
  papyrus: "Fusion:Geck.GetGroupTargetCount({self})"
  arg_kinds: []
  return_kind: int
GetIdleDoneOnce:
  papyrus: "Fusion:Geck.GetIdleDoneOnce({self})"
  arg_kinds: []
  return_kind: int
GetIsPlayableRace:
  papyrus: "Fusion:Geck.GetIsPlayableRace({self})"
  arg_kinds: []
  return_kind: int
GetLastHitCritical:
  papyrus: "Fusion:Geck.GetLastHitCritical({self})"
  arg_kinds: []
  return_kind: int
GetOffersServicesNow:
  papyrus: "Fusion:Geck.GetOffersServicesNow({self})"
  arg_kinds: []
  return_kind: int
GetPlantedExplosive:
  papyrus: "Fusion:Geck.GetPlantedExplosive({self})"
  arg_kinds: []
  return_kind: int
GetPlayerTeammateCount:
  papyrus: "Fusion:Geck.GetPlayerTeammateCount({self})"
  arg_kinds: []
  return_kind: int
GetTrespassWarningLevel:
  papyrus: "Fusion:Geck.GetTrespassWarningLevel({self})"
  arg_kinds: []
  return_kind: int
IsActorAVictim:
  papyrus: "Fusion:Geck.IsActorAVictim({self})"
  arg_kinds: []
  return_kind: int
IsCloudy:
  papyrus: "Fusion:Geck.IsCloudy({self})"
  arg_kinds: []
  return_kind: int
IsContinuingPackagePCNear:
  papyrus: "Fusion:Geck.IsContinuingPackagePCNear({self})"
  arg_kinds: []
  return_kind: int
IsInDangerousWater:
  papyrus: "Fusion:Geck.IsInDangerousWater({self})"
  arg_kinds: []
  return_kind: int
IsInMyOwnedCell:
  papyrus: "Fusion:Geck.IsInMyOwnedCell({self})"
  arg_kinds: []
  return_kind: int
IsMoving:
  papyrus: "Fusion:Geck.IsMoving({self})"
  arg_kinds: []
  return_kind: int
IsPCAMurderer:
  papyrus: "Fusion:Geck.IsPCAMurderer({self})"
  arg_kinds: []
  return_kind: int
IsPleasant:
  papyrus: "Fusion:Geck.IsPleasant({self})"
  arg_kinds: []
  return_kind: int
IsRunning:
  papyrus: "Fusion:Geck.IsRunning({self})"
  arg_kinds: []
  return_kind: int
IsSnowing:
  papyrus: "Fusion:Geck.IsSnowing({self})"
  arg_kinds: []
  return_kind: int
IsSwimming:
  papyrus: "Fusion:Geck.IsSwimming({self})"
  arg_kinds: []
  return_kind: int
IsTimePassing:
  papyrus: "Fusion:Geck.IsTimePassing({self})"
  arg_kinds: []
  return_kind: int
IsTrespassing:
  papyrus: "Fusion:Geck.IsTrespassing({self})"
  arg_kinds: []
  return_kind: int
IsTurning:
  papyrus: "Fusion:Geck.IsTurning({self})"
  arg_kinds: []
  return_kind: int
IsWaiting:
  papyrus: "Fusion:Geck.IsWaiting({self})"
  arg_kinds: []
  return_kind: int
IsWaterObject:
  papyrus: "Fusion:Geck.IsWaterObject({self})"
  arg_kinds: []
  return_kind: int
SameFactionAsPC:
  papyrus: "Fusion:Geck.SameFactionAsPC({self})"
  arg_kinds: []
  return_kind: int
SameRaceAsPC:
  papyrus: "Fusion:Geck.SameRaceAsPC({self})"
  arg_kinds: []
  return_kind: int
SameSexAsPC:
  papyrus: "Fusion:Geck.SameSexAsPC({self})"
  arg_kinds: []
  return_kind: int
GetTimeDead:
  papyrus: "Fusion:Geck.GetTimeDead({self})"
  arg_kinds: []
  return_kind: float
GetClothingValue:
  papyrus: "Fusion:Geck.GetClothingValue({self})"
  arg_kinds: []
  return_kind: float
GetCurrentWeatherPercent:
  papyrus: "Fusion:Geck.GetCurrentWeatherPercent({self})"
  arg_kinds: []
  return_kind: float
GetWindSpeed:
  papyrus: "Fusion:Geck.GetWindSpeed({self})"
  arg_kinds: []
  return_kind: float
getweatherpct:
  papyrus: "Fusion:Geck.GetCurrentWeatherPercent({self})"
  arg_kinds: []
  return_kind: float
Exists:
  papyrus: "Fusion:Geck.Exists({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
GetFactionCombatReaction:
  papyrus: "Fusion:Geck.GetFactionCombatReaction({self}, {arg0}, {arg1})"
  arg_kinds: [formkey, formkey]
  return_kind: int
GetFactionRankDifference:
  papyrus: "Fusion:Geck.GetFactionRankDifference({self}, {arg0}, {arg1})"
  arg_kinds: [formkey, object_reference]
  return_kind: int
GetIsClass:
  papyrus: "Fusion:Geck.GetIsClass({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
GetIsUsedItem:
  papyrus: "Fusion:Geck.GetIsUsedItem({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
GetIsUsedItemEquipType:
  papyrus: "Fusion:Geck.GetIsUsedItemEquipType({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
GetIsVoiceType:
  papyrus: "Fusion:Geck.GetIsVoiceType({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
GetPCExpelled:
  papyrus: "Fusion:Geck.GetPCExpelled({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
GetPCFactionAttack:
  papyrus: "Fusion:Geck.GetPCFactionAttack({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
GetPCFactionMurder:
  papyrus: "Fusion:Geck.GetPCFactionMurder({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
GetSpellUsageNum:
  papyrus: "Fusion:Geck.GetSpellUsageNum({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
GetTalkedToPCParam:
  papyrus: "Fusion:Geck.GetTalkedToPCParam({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
IsCellOwner:
  papyrus: "Fusion:Geck.IsCellOwner({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
IsLastIdlePlayed:
  papyrus: "Fusion:Geck.IsLastIdlePlayed({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
IsTalkingActivatorActor:
  papyrus: "Fusion:Geck.IsTalkingActivatorActor({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
IsWeaponSkillType:
  papyrus: "Fusion:Geck.IsWeaponSkillType({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: int
SameFaction:
  papyrus: "Fusion:Geck.SameFaction({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
SameRace:
  papyrus: "Fusion:Geck.SameRace({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
SameSex:
  papyrus: "Fusion:Geck.SameSex({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
IsCellOwner/2:
  papyrus: "Fusion:Geck.IsCellOwner({self}, {arg0}, {arg1})"
  arg_kinds: [formkey, formkey]
  return_kind: int
GetThreatRatio:
  papyrus: "Fusion:Geck.GetThreatRatio({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: float
GetPCIsClass:
  papyrus: "Fusion:Geck.GetPCIsClass({arg0})"
  arg_kinds: [formkey]
  return_kind: int
PlayerInRegion:
  papyrus: "Fusion:Geck.PlayerInRegion({arg0})"
  arg_kinds: [formkey]
  return_kind: int
GetIsObjectType:
  papyrus: "Fusion:Geck.GetIsObjectType({self}, {arg0})"
  arg_kinds: [int]
  return_kind: int
GetIsUsedItemType:
  papyrus: "Fusion:Geck.GetIsUsedItemType({self}, {arg0})"
  arg_kinds: [int]
  return_kind: int
GetStartingPos:
  papyrus: "Fusion:Geck.GetStartingPos({self}, \"{arg0}\")"
  arg_kinds: [axis]
  return_kind: float
GetStartingAngle:
  papyrus: "Fusion:Geck.GetStartingAngle({self}, \"{arg0}\")"
  arg_kinds: [axis]
  return_kind: float
AdvancePCLevel:
  papyrus: "Fusion:Geck.AdvancePCLevel()"
  arg_kinds: []
  return_kind: void
AdvLevel:
  papyrus: "Fusion:Geck.AdvancePCLevel()"
  arg_kinds: []
  return_kind: void
DisableAllActors:
  papyrus: "Fusion:Geck.DisableAllActors()"
  arg_kinds: []
  return_kind: void
DisAA:
  papyrus: "Fusion:Geck.DisableAllActors()"
  arg_kinds: []
  return_kind: void
DuplicateAllItems:
  papyrus: "Fusion:Geck.DuplicateAllItems({self})"
  arg_kinds: []
  return_kind: void
DuplicateAllItems/1:
  papyrus: "Fusion:Geck.DuplicateAllItems({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: void
DuplicateAllItems/2:
  papyrus: "Fusion:Geck.DuplicateAllItems({self}, {arg0}, {arg1})"
  arg_kinds: [object_reference, int]
  return_kind: void
DuplicateNPCStats:
  papyrus: "Fusion:Geck.DuplicateNPCStats({self})"
  arg_kinds: []
  return_kind: void
DuplicateNPCStats/1:
  papyrus: "Fusion:Geck.DuplicateNPCStats({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: void
EssentialDeathReload:
  papyrus: "Fusion:Geck.EssentialDeathReload({arg0})"
  arg_kinds: [string]
  return_kind: void
EvaluateSpellConditions:
  papyrus: "Fusion:Geck.EvaluateSpellConditions({self})"
  arg_kinds: []
  return_kind: void
esc:
  papyrus: "Fusion:Geck.EvaluateSpellConditions({self})"
  arg_kinds: []
  return_kind: void
KillAllActors:
  papyrus: "Fusion:Geck.KillAllActors()"
  arg_kinds: []
  return_kind: void
KillAllActors/1:
  papyrus: "Fusion:Geck.KillAllActors({arg0})"
  arg_kinds: [object_reference]
  return_kind: void
killall:
  papyrus: "Fusion:Geck.KillAllActors()"
  arg_kinds: []
  return_kind: void
ModAmountSoldStolen:
  papyrus: "Fusion:Geck.ModAmountSoldStolen({self}, {arg0})"
  arg_kinds: [int]
  return_kind: void
ModFactionReaction:
  papyrus: "Fusion:Geck.ModFactionReaction({arg0}, {arg1}, {arg2})"
  arg_kinds: [formkey, formkey, int]
  return_kind: void
PlayMagicEffectVisuals:
  papyrus: "Fusion:Geck.PlayMagicEffectVisuals({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: void
PlayMagicEffectVisuals/2:
  papyrus: "Fusion:Geck.PlayMagicEffectVisuals({self}, {arg0}, {arg1})"
  arg_kinds: [formkey, float]
  return_kind: void
PME:
  papyrus: "Fusion:Geck.PlayMagicEffectVisuals({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: void
ResetFallDamageTimer:
  papyrus: "Fusion:Geck.ResetFallDamageTimer({self})"
  arg_kinds: []
  return_kind: void
SelectPlayerSpell:
  papyrus: "Fusion:Geck.SelectPlayerSpell({arg0})"
  arg_kinds: [formkey]
  return_kind: void
spspell:
  papyrus: "Fusion:Geck.SelectPlayerSpell({arg0})"
  arg_kinds: [formkey]
  return_kind: void
SetActorRefraction:
  papyrus: "Fusion:Geck.SetActorRefraction({self}, {arg0})"
  arg_kinds: [float]
  return_kind: void
sar:
  papyrus: "Fusion:Geck.SetActorRefraction({self}, {arg0})"
  arg_kinds: [float]
  return_kind: void
SetAudioMultithreading:
  papyrus: "Fusion:Geck.SetAudioMultithreading({arg0})"
  arg_kinds: [int]
  return_kind: void
SAM:
  papyrus: "Fusion:Geck.SetAudioMultithreading({arg0})"
  arg_kinds: [int]
  return_kind: void
SetClass:
  papyrus: "Fusion:Geck.SetClass({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: void
SetDefaultOpen:
  papyrus: "Fusion:Geck.SetDefaultOpen({self}, {arg0})"
  arg_kinds: [int]
  return_kind: void
SetForceRun:
  papyrus: "Fusion:Geck.SetForceRun({self}, {arg0})"
  arg_kinds: [int]
  return_kind: void
SetImageSpace:
  papyrus: "Fusion:Geck.SetImageSpace({self})"
  arg_kinds: []
  return_kind: void
SetImageSpace/1:
  papyrus: "Fusion:Geck.SetImageSpace({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: void
SetPCExpelled:
  papyrus: "Fusion:Geck.SetPCExpelled({arg0}, {arg1})"
  arg_kinds: [formkey, int]
  return_kind: void
SetPCFactionAttack:
  papyrus: "Fusion:Geck.SetPCFactionAttack({arg0}, {arg1})"
  arg_kinds: [formkey, int]
  return_kind: void
SetPCFactionMurder:
  papyrus: "Fusion:Geck.SetPCFactionMurder({arg0}, {arg1})"
  arg_kinds: [formkey, int]
  return_kind: void
SetRigidBodyMass:
  papyrus: "Fusion:Geck.SetRigidBodyMass({self}, {arg0})"
  arg_kinds: [float]
  return_kind: void
SetShowQuestItems:
  papyrus: "Fusion:Geck.SetShowQuestItems({arg0})"
  arg_kinds: [int]
  return_kind: void
SetSize:
  papyrus: "Fusion:Geck.SetSize({self}, {arg0})"
  arg_kinds: [float]
  return_kind: void
CSize:
  papyrus: "Fusion:Geck.SetSize({self}, {arg0})"
  arg_kinds: [float]
  return_kind: void
ShowQuestStages:
  papyrus: "Fusion:Geck.ShowQuestStages({arg0})"
  arg_kinds: [formkey]
  return_kind: void
SQS:
  papyrus: "Fusion:Geck.ShowQuestStages({arg0})"
  arg_kinds: [formkey]
  return_kind: void
StopMagicEffectVisuals:
  papyrus: "Fusion:Geck.StopMagicEffectVisuals({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: void
SME:
  papyrus: "Fusion:Geck.StopMagicEffectVisuals({self}, {arg0})"
  arg_kinds: [formkey]
  return_kind: void
ToggleActorsAI:
  papyrus: "Fusion:Geck.ToggleActorsAI()"
  arg_kinds: []
  return_kind: void
ToggleMotionBlur:
  papyrus: "Fusion:Geck.ToggleMotionBlur()"
  arg_kinds: []
  return_kind: void
tmb:
  papyrus: "Fusion:Geck.ToggleMotionBlur()"
  arg_kinds: []
  return_kind: void
ShowLockpickMenu:
  papyrus: "Fusion:Geck.ShowLockpickMenu({self})"
  arg_kinds: []
  return_kind: void
ShowLockpickMenu/1:
  papyrus: "Fusion:Geck.ShowLockpickMenu({self}, {arg0})"
  arg_kinds: [int]
  return_kind: void
slpm:
  papyrus: "Fusion:Geck.ShowLockpickMenu({self})"
  arg_kinds: []
  return_kind: void
ShowLockpickMenuDebug:
  papyrus: "Fusion:Geck.ShowLockpickMenuDebug({self})"
  arg_kinds: []
  return_kind: void
ShowLockpickMenuDebug/1:
  papyrus: "Fusion:Geck.ShowLockpickMenuDebug({self}, {arg0})"
  arg_kinds: [int]
  return_kind: void
SetCameraFOV:
  papyrus: "Fusion:Geck.SetCameraFOV()"
  arg_kinds: []
  return_kind: void
SetCameraFOV/1:
  papyrus: "Fusion:Geck.SetCameraFOV({arg0})"
  arg_kinds: [float]
  return_kind: void
SetCameraFOV/2:
  papyrus: "Fusion:Geck.SetCameraFOV({arg0}, {arg1})"
  arg_kinds: [float, float]
  return_kind: void
FOV:
  papyrus: "Fusion:Geck.SetCameraFOV()"
  arg_kinds: []
  return_kind: void
FOV/1:
  papyrus: "Fusion:Geck.SetCameraFOV({arg0})"
  arg_kinds: [float]
  return_kind: void
FOV/2:
  papyrus: "Fusion:Geck.SetCameraFOV({arg0}, {arg1})"
  arg_kinds: [float, float]
  return_kind: void
Cos:
  papyrus: "Fusion:Geck.Cos({arg0}, false)"
  arg_kinds: [float]
  return_kind: float
Cos/2:
  papyrus: "Fusion:Geck.Cos({arg0}, {arg1} != 0)"
  arg_kinds: [float, int]
  return_kind: float
Log:
  papyrus: "Fusion:Geck.Log({arg0}, 0.0)"
  arg_kinds: [float]
  return_kind: float
Log/2:
  papyrus: "Fusion:Geck.Log({arg0}, {arg1})"
  arg_kinds: [float, float]
  return_kind: float
GetForceRun:
  papyrus: "Fusion:Geck.GetForceRun({self} as Actor)"
  arg_kinds: []
  return_kind: bool
ChallengeLocked:
  papyrus: "Fusion:Geck.ChallengeLocked({arg0})"
  arg_kinds: [name]
  return_kind: bool
RemoveMerchantContainer:
  papyrus: "Fusion:Geck.RemoveMerchantContainer({self} as Actor)"
  arg_kinds: []
  return_kind: void
GetVATSBackAreaFree:
  papyrus: "Fusion:Geck.GetVATSBackAreaFree({self})"
  arg_kinds: []
  return_kind: int
GetVATSBackAreaFree/1:
  papyrus: "Fusion:Geck.GetVATSBackAreaFree({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
GetVATSBackTargetVisible:
  papyrus: "Fusion:Geck.GetVATSBackTargetVisible({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
GetVATSFrontAreaFree:
  papyrus: "Fusion:Geck.GetVATSFrontAreaFree({self})"
  arg_kinds: []
  return_kind: int
GetVATSFrontAreaFree/1:
  papyrus: "Fusion:Geck.GetVATSFrontAreaFree({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
GetVATSFrontTargetVisible:
  papyrus: "Fusion:Geck.GetVATSFrontTargetVisible({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
GetVATSLeftAreaFree:
  papyrus: "Fusion:Geck.GetVATSLeftAreaFree({self})"
  arg_kinds: []
  return_kind: int
GetVATSLeftAreaFree/1:
  papyrus: "Fusion:Geck.GetVATSLeftAreaFree({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
GetVATSLeftTargetVisible:
  papyrus: "Fusion:Geck.GetVATSLeftTargetVisible({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
GetVATSRightAreaFree:
  papyrus: "Fusion:Geck.GetVATSRightAreaFree({self})"
  arg_kinds: []
  return_kind: int
GetVATSRightAreaFree/1:
  papyrus: "Fusion:Geck.GetVATSRightAreaFree({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
GetVATSRightTargetVisible:
  papyrus: "Fusion:Geck.GetVATSRightTargetVisible({self}, {arg0})"
  arg_kinds: [object_reference]
  return_kind: int
"#;

const RENOLDS_TRIGGER_SCPT_LOCAL: u32 = 0x134491;
const HOSTAGE_ACTOR_SCPT_LOCAL: u32 = 0x123191;
const VTECHATTICUP_QUST_LOCAL: u32 = 0x11F935;
const POWER_ARMOR_QUST_LOCAL: u32 = 0x06136D;
const RENOLDS_ACCEPT_INFO_LOCAL: u32 = 0x130161;
const RENOLDS_COMPLETE_INFO_LOCAL: u32 = 0x134B9B;

/// One entry of `fnv_to_fo4_script_functions.yaml`; only the fields the semantic pass needs.
#[derive(Debug, Clone)]
pub struct FunctionEntry {
    /// Papyrus call template (e.g. `"{self}.GetValue({arg0})"`).
    pub papyrus: Option<String>,
    /// Multi-line expansion template (alternative to `papyrus`).
    pub expansion: Option<String>,
    /// `"drop_with_warning"`: the function has no FO4 equivalent.
    pub rewrite: Option<String>,
    /// Per-argument semantic kinds (`"actor_value"`, `"quest"`).
    pub arg_kinds: Vec<String>,
}

/// Translation context built from the two YAML map files; keys are ASCII lower-case.
#[derive(Debug)]
pub struct FnvScriptContext {
    pub function_map: HashMap<String, FunctionEntry>,
    pub actor_value_map: HashMap<String, String>,
}

impl FnvScriptContext {
    pub fn load() -> Result<Self, LoadError> {
        let function_map = load_function_map_with_adapters(None)?;
        let actor_value_map = load_actor_value_map()?;

        Ok(Self {
            function_map,
            actor_value_map,
        })
    }

    pub fn load_for_exact_slice_record(
        editor_id: &str,
        source_form_key: &str,
        mod_prefix: &str,
    ) -> Result<Self, LoadError> {
        let adapters = exact_slice_adapters(editor_id, source_form_key, mod_prefix);
        let function_map = load_function_map_with_adapters(adapters)?;
        let actor_value_map = load_actor_value_map()?;
        Ok(Self {
            function_map,
            actor_value_map,
        })
    }
}

/// The shared native parser/lowerer function map plus pair-scoped mappings whose FO4 semantics are explicit. Unsafe
/// gameplay adapters stay terminal `Drop` entries, never plausible-looking Papyrus.
pub fn load_native_function_map() -> Result<NativeFunctionMap, LoadError> {
    static BASE: LazyLock<Result<NativeFunctionMap, LoadError>> =
        LazyLock::new(|| load_native_function_map_with_adapters(None));
    BASE.clone()
}

static CORPUS_FUNCTIONS: LazyLock<Result<NativeFunctionMap, LoadError>> = LazyLock::new(|| {
    load_native_function_map_with_adapters(Some(&corpus_adapters(LEGENDS_SCRIPT_NATIVES_ENABLED)))
});

pub fn load_native_function_map_for_exact_slice_record(
    editor_id: &str,
    source_form_key: &str,
    mod_prefix: &str,
) -> Result<NativeFunctionMap, LoadError> {
    let adapters = exact_slice_adapters(editor_id, source_form_key, mod_prefix);
    with_exact_adapters(load_native_function_map()?, adapters)
}

fn with_exact_adapters(map: NativeFunctionMap, adapters: Option<&str>) -> Result<NativeFunctionMap, LoadError> {
    match adapters {
        Some(yaml) => native_entries(yaml).map(|entries| map.with_entries(entries)),
        None => Ok(map),
    }
}

fn load_native_function_map_with_adapters(
    adapters: Option<&str>,
) -> Result<NativeFunctionMap, LoadError> {
    let yaml = complete_function_map_yaml(adapters);
    native_entries(&yaml).map(|map| map.with_extender_stubs(include_str!("data/extender_commands.tsv")))
}

fn native_entries(yaml: &str) -> Result<NativeFunctionMap, LoadError> {
    NativeFunctionMap::from_yaml(yaml)
        .map_err(|error| LoadError::Malformed("native function map".into(), error.to_string()))
}

pub(crate) fn native_actor_values() -> Result<&'static HashMap<String, String>, LoadError> {
    static VALUES: LazyLock<Result<HashMap<String, String>, LoadError>> = LazyLock::new(load_actor_value_map);
    VALUES.as_ref().map_err(Clone::clone)
}

pub fn load_native_actor_value_map() -> Result<HashMap<String, String>, LoadError> {
    native_actor_values().cloned()
}


fn load_function_map_with_adapters(
    adapters: Option<&str>,
) -> Result<HashMap<String, FunctionEntry>, LoadError> {
    let path = "fnv_to_fo4_script_functions.yaml";
    let text = complete_function_map_yaml(adapters);

    let raw: serde_json::Value = serde_saphyr::from_str(&text)
        .map_err(|e| LoadError::Malformed(path.to_string(), e.to_string()))?;

    let map = raw.as_object().ok_or_else(|| {
        LoadError::Malformed(
            path.to_string(),
            "expected a mapping at the top level".into(),
        )
    })?;

    let mut out = HashMap::with_capacity(map.len());
    for (name, value) in map {
        let entry = parse_function_entry(name, value)?;
        out.insert(name.to_lowercase(), entry);
    }
    Ok(out)
}

/// The map for a lenient quest or result script: [`CORPUS_ADAPTERS`] over the shared map, then the record's exact-slice
/// adapters over both.
pub fn load_native_function_map_for_corpus_record(
    editor_id: &str,
    source_form_key: &str,
    mod_prefix: &str,
) -> Result<NativeFunctionMap, LoadError> {
    let adapters = exact_slice_adapters(editor_id, source_form_key, mod_prefix);
    with_exact_adapters(CORPUS_FUNCTIONS.clone()?, adapters)
}

/// An SCPT's map: its exact-slice adapters over the shared map when it is an audited record, else the corpus map.
pub fn load_native_function_map_for_scpt_record(
    editor_id: &str,
    source_form_key: &str,
    mod_prefix: &str,
) -> Result<NativeFunctionMap, LoadError> {
    match exact_slice_adapters(editor_id, source_form_key, mod_prefix) {
        Some(exact) => with_exact_adapters(load_native_function_map()?, Some(exact)),
        None => CORPUS_FUNCTIONS.clone(),
    }
}

fn corpus_adapters(legends_natives: bool) -> String {
    if legends_natives {
        override_entries(override_entries(CORPUS_ADAPTERS.to_string(), LEGENDS_SCRIPT_NATIVES), LEGENDS_GECK_FUNCTIONS)
    } else {
        CORPUS_ADAPTERS.to_string()
    }
}

fn complete_function_map_yaml(adapters: Option<&str>) -> String {
    let mut base = include_str!("data/fnv_to_fo4_script_functions.yaml").to_string();
    base.push('\n');
    // xNVSE commands Fusion:NVSE provides (no name collides with a GECK function).
    base.push_str(include_str!("data/nvse_script_functions.yaml"));
    base.push('\n');
    base.push_str(VERIFIED_PAIR_FUNCTIONS);
    match adapters {
        Some(adapters) => override_entries(base, adapters),
        None => base,
    }
}

/// The complete GECK map (FNV corpus adapters, Fusion:Geck) under a source game that shares the GECK language
/// (Oblivion): an overlay entry `Name` replaces the GECK `Name` and every `Name/arity` variant of it.
/// Every script asks for the same overlay, and parsing the map takes longer than converting the script.
pub fn load_native_function_map_with_overlay(overlay: &str) -> Result<NativeFunctionMap, LoadError> {
    static MAPS: LazyLock<Mutex<HashMap<String, NativeFunctionMap>>> = LazyLock::new(Default::default);
    let mut maps = MAPS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(map) = maps.get(overlay) { return Ok(map.clone()); }
    let map = parse_native_function_map_with_overlay(overlay)?;
    maps.insert(overlay.to_string(), map.clone());
    Ok(map)
}

fn parse_native_function_map_with_overlay(overlay: &str) -> Result<NativeFunctionMap, LoadError> {
    let names: HashSet<String> = overlay.lines()
        .filter(|line| !line.starts_with(char::is_whitespace) && line.trim_end().ends_with(':') && !line.starts_with('#'))
        .map(|line| line.trim_end().trim_end_matches(':').to_ascii_lowercase())
        .collect();
    // Every entry whose name, arity suffix aside, the overlay defines.
    let drop_overlaid = |yaml: &str| yaml.lines().fold((String::new(), false), |(mut out, skipping), line| {
        let trimmed = line.trim_end();
        let skipping = if !line.starts_with(char::is_whitespace) && trimmed.ends_with(':') && !trimmed.starts_with('#') {
            let name = trimmed.trim_end_matches(':').to_ascii_lowercase();
            names.contains(&name) || names.contains(name.split('/').next().unwrap_or_default())
        } else { skipping };
        if !skipping { out.push_str(line); out.push('\n'); }
        (out, skipping)
    }).0;
    let geck = drop_overlaid(&override_entries(complete_function_map_yaml(None), &corpus_adapters(LEGENDS_SCRIPT_NATIVES_ENABLED)));
    NativeFunctionMap::from_yaml(&format!("{geck}\n{overlay}"))
        .map_err(|error| LoadError::Malformed("native function map".into(), error.to_string()))
}

/// `base` with every top-level entry `adapters` defines replaced by the adapter's.
fn override_entries(base: String, adapters: &str) -> String {
    let overrides = adapters
        .lines()
        .filter(|line| !line.starts_with(char::is_whitespace))
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && line.ends_with(':'))
        .map(|line| line.trim_end_matches(':').to_ascii_lowercase())
        .collect::<HashSet<_>>();
    let mut output = String::new();
    let mut skipping = false;
    for line in base.lines() {
        if !line.starts_with(char::is_whitespace) {
            let trimmed = line.trim();
            if trimmed.ends_with(':') && !trimmed.starts_with('#') {
                skipping = overrides.contains(&trimmed.trim_end_matches(':').to_ascii_lowercase());
            } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
                skipping = false;
            }
        }
        if !skipping {
            output.push_str(line);
            output.push('\n');
        }
    }
    output.push_str(adapters);
    output
}

fn exact_slice_adapters(
    editor_id: &str,
    source_form_key: &str,
    _mod_prefix: &str,
) -> Option<&'static str> {
    let (local, plugin) = form_key_identity(source_form_key)?;
    if !plugin.eq_ignore_ascii_case("FalloutNV.esm") {
        return None;
    }
    match local {
        RENOLDS_TRIGGER_SCPT_LOCAL
            if editor_id.eq_ignore_ascii_case("NVTechatticupRenoldsDialogueScript") =>
        {
            Some(RENOLDS_TRIGGER_ADAPTERS)
        }
        HOSTAGE_ACTOR_SCPT_LOCAL if editor_id.eq_ignore_ascii_case("TecMineHostage") => {
            Some(HOSTAGE_ACTOR_ADAPTERS)
        }
        VTECHATTICUP_QUST_LOCAL if editor_id.eq_ignore_ascii_case("VTechatticup") => {
            Some(VTECHATTICUP_FRAGMENT_ADAPTERS)
        }
        POWER_ARMOR_QUST_LOCAL if editor_id.eq_ignore_ascii_case("FreeformPowerArmor") => {
            Some(POWER_ARMOR_FRAGMENT_ADAPTERS)
        }
        RENOLDS_ACCEPT_INFO_LOCAL | RENOLDS_COMPLETE_INFO_LOCAL
            if editor_id.eq_ignore_ascii_case("INFO") =>
        {
            Some(VTECHATTICUP_INFO_ADAPTERS)
        }
        _ => None,
    }
}

fn form_key_identity(source_form_key: &str) -> Option<(u32, &str)> {
    let (local, plugin) = source_form_key.split_once([':', '@'])?;
    let local = local.trim().trim_start_matches("0x");
    Some((u32::from_str_radix(local, 16).ok()?, plugin.trim()))
}

fn parse_function_entry(name: &str, value: &serde_json::Value) -> Result<FunctionEntry, LoadError> {
    let obj = value.as_object().ok_or_else(|| {
        LoadError::Malformed(
            name.to_string(),
            "function-map entry must be a mapping".into(),
        )
    })?;

    let papyrus = obj
        .get("papyrus")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let expansion = obj
        .get("expansion")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let rewrite = obj
        .get("rewrite")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let arg_kinds = obj
        .get("arg_kinds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    Ok(FunctionEntry {
        papyrus,
        expansion,
        rewrite,
        arg_kinds,
    })
}

fn load_actor_value_map() -> Result<HashMap<String, String>, LoadError> {
    let path = "fnv_to_fo4_actor_values.yaml";
    let text = include_str!("data/fnv_to_fo4_actor_values.yaml");

    let raw: serde_json::Value = serde_saphyr::from_str(text)
        .map_err(|e| LoadError::Malformed(path.to_string(), e.to_string()))?;

    let map = raw.as_object().ok_or_else(|| {
        LoadError::Malformed(
            path.to_string(),
            "expected a mapping at the top level".into(),
        )
    })?;

    let mut out = HashMap::with_capacity(map.len());
    for (name, value) in map {
        // Null entries (`Karma: null`) are FNV actor values with no FO4 equivalent.
        if let Some(mapped) = value.as_str() {
            out.insert(name.to_lowercase(), mapped.to_string());
        }
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub enum LoadError {
    Malformed(String, String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Malformed(path, msg) => {
                write!(f, "malformed map file {path}: {msg}")
            }
        }
    }
}

impl std::error::Error for LoadError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reputation_karma_and_skills_lower_to_legends_natives() {
        use fnv_script_native::context::{FnvScriptContext as NativeContext, SymbolMetadata, TargetMetadata};
        let mut target = TargetMetadata::for_extends("ObjectReference");
        target.insert_symbol("RepNVNCR", SymbolMetadata::new("RepNVNCR", "ActorValue").with_static_record_kind("reputation"));
        let ctx = NativeContext {
            function_map: load_native_function_map().unwrap(),
            actor_value_map: load_native_actor_value_map().unwrap(),
            mod_prefix: "B21_T".into(),
            strict: true,
            script_class_name: "B21_T_Rep".into(),
            target,
            papyrus_extends: "ObjectReference".into(),
        };
        let source = "ScriptName T\nfloat f\nshort s\nBegin GameMode\n\
            set f to GetAV Science\nset f to GetBaseAV SmallGuns\nset f to GetPermanentActorValue Survival\nModAV Sneak 5\nSetAV Lockpick 50\n\
            ForceAV Speech 75\nModPCSkill Repair 10\nset f to GetActorValue Strength\n\
            AddReputation RepNVNCR 1 3\nAddReputationExact RepNVNCR 0 5\nRemoveReputation RepNVNCR 1 2\n\
            RemoveReputationExact RepNVNCR 0 1.5\nSetReputation RepNVNCR 1 20\nset f to GetReputation RepNVNCR 0\n\
            set f to GetReputationPct RepNVNCR 1\nset s to GetReputationThreshold RepNVNCR 2\nRewardKarma -25\n\
            set f to GetAV Karma\nEnd\n";
        let script = fnv_script_native::parser::parse_script(source).unwrap();
        let psc = fnv_script_native::emit::emit_psc(&fnv_script_native::lower::lower(&script, &ctx).unwrap());
        for expected in [
            "FusionFramework:FameInfamy.Add(RepNVNCR, 1 as Int, 3 as Int)",
            "FusionFramework:FameInfamy.AddExact(RepNVNCR, 0 as Int, 5 as Float)",
            "FusionFramework:FameInfamy.Remove(RepNVNCR, 1 as Int, 2 as Int)",
            "FusionFramework:FameInfamy.RemoveExact(RepNVNCR, 0 as Int, 1.5 as Float)",
            "FusionFramework:FameInfamy.Set(RepNVNCR, 1 as Int, 20 as Float)",
            "FusionFramework:FameInfamy.Get(RepNVNCR, 0 as Int)",
            "FusionFramework:FameInfamy.GetPct(RepNVNCR, 1 as Int)",
            "FusionFramework:FameInfamy.GetThreshold(RepNVNCR, 2 as Int)",
            "FusionFramework:Karma.Reward(-25 as Float)",
            "GetValue(FusionFramework:Karma.KarmaActorValue())",
            "GetValue(B21_LotW_Skills.Science())",
            "GetBaseValue(B21_LotW_Skills.Guns())",
            "B21_LotW_Skills.GetPermanentValue(Self as Actor, B21_LotW_Skills.Survival())",
            "ModValue(B21_LotW_Skills.Sneak(), 5",
            "SetValue(B21_LotW_Skills.Lockpick(), 50",
            "B21_LotW_Skills.ForceValue(Self as Actor, B21_LotW_Skills.Speech(), 75 as Float)",
            "B21_LotW_Skills.ModPCSkill(B21_LotW_Skills.Repair(), 10 as Float)",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
    }

    #[test]
    fn legends_script_natives_lower_and_compile_against_the_stub() {
        use fnv_script_native::context::{FnvScriptContext as NativeContext, SymbolMetadata, TargetMetadata};
        let yaml = complete_function_map_yaml(Some(&corpus_adapters(true)));
        let mut target = TargetMetadata::for_extends("Actor");
        for (name, ty) in [
            ("Pkg", "Package"), ("Greet", "Topic"), ("Base", "ActorBase"), ("Npc", "Actor"), ("Gun", "Weapon"),
            ("Spot", "ObjectReference"), ("Q", "Quest"), ("Holdouts", "FormList"), ("Spl", "Spell"),
            ("Chair", "ObjectReference"), ("FacA", "Faction"), ("FacB", "Faction"), ("Suite", "Perk"), ("Escort", "Actor"),
        ] {
            target.insert_symbol(name, SymbolMetadata::new(name, ty));
        }
        target.quest_teammates.insert("escort".into());
        let ctx = NativeContext {
            function_map: NativeFunctionMap::from_yaml(&yaml).unwrap(),
            actor_value_map: load_native_actor_value_map().unwrap(),
            mod_prefix: "B21_T".into(),
            strict: true,
            script_class_name: "B21_T_Natives".into(),
            target,
            papyrus_extends: "Actor".into(),
        };
        let source = "ScriptName T\nshort s\nBegin OnLoad\nDisablePlayerControls\nDisablePlayerControls 1 0 1 0 0 0 0\n\
            EnablePlayerControls\nEnableFastTravel 0\nAddScriptPackage Pkg\nStartConversation Npc Greet\n\
            set s to IsAnimPlaying Forward\nset s to GetDeadCount Base\nset s to GetTalkedToPC\nIgnoreCrime 1\n\
            SetTalkingActivatorActor Npc\nUseWeapon Gun Spot Npc 3 0 0 1 0\nUseWeapon Gun Spot Npc 25\nSetQuestDelay Q 0.5\n\
            RemoveAllTypedItems Spot 1 0 40 Holdouts\nRemoveAllTypedItems Spot\nRemoveScriptPackage\nRemoveScriptPackage Pkg\n\
            set s to IsSpellTarget Spl\nset s to IsCombatTarget Npc\nset s to IsCurrentFurnitureRef Chair\nModPCMiscStat \"Bobbleheads Found\", 1\n\
            SetOwnership FacA\nsetAngle Z 90\nSetPos X 10\nSetActorAlpha 0.5\n\
            saa 1\nPipboyRadioOff\nResetPipboyManager\nset s to GetFactionRelation Npc\n\
            SetEnemy FacA FacB 0\nSetBroadcastState 0\nNpc.SetPlayerTeammate 1\nEscort.SetPlayerTeammate 1\nAddPerk Suite 1\nOpenTeammateContainer\nSetNPCRadio 1 Spot\nSetNPCRadio 0\nSpot.StartRadioConversation Greet\nSpot.StartRadioConversation\nEnd\n";
        let psc = fnv_script_native::emit::emit_psc(
            &fnv_script_native::lower::lower(&fnv_script_native::parser::parse_script(source).unwrap(), &ctx).unwrap(),
        );
        assert!(psc.contains("Fusion:Geck.DisablePlayerControls(1 != 0, 1 != 0, 1 != 0, 1 != 0, 0 != 0, 0 != 0, 0 != 0)"), "{psc}");
        assert!(psc.contains("Fusion:Geck.IsAnimPlaying(Self, \"Forward\")"), "{psc}");
        for expected in [
            "Fusion:Geck.UseWeapon(Self as Actor, Gun as Weapon, Spot, Npc, 3, 0 != 0, 0 != 0, 1 != 0, 0 != 0, None)",
            "Fusion:Geck.UseWeapon(Self as Actor, Gun as Weapon, Spot, Npc, 25, 1 != 0, 1 != 0, 0 != 0, 0 != 0, None)",
            "Fusion:Geck.SetTalkingActivatorActor(Self, Npc as Actor)",
            "Fusion:Geck.SetQuestDelay(Q, 0.5)",
            "Fusion:Geck.RemoveAllTypedItems(Self, Spot, 1 != 0, 0 != 0, 40, Holdouts as FormList)",
            "Fusion:Geck.RemoveAllTypedItems(Self, Spot, 0 != 0, 0 != 0, 0, None)",
            "Fusion:Geck.RemoveScriptPackage(Self as Actor, None)",
            "Fusion:Geck.RemoveScriptPackage(Self as Actor, Pkg)",
            "Fusion:Geck.IsSpellTarget(Self as Actor, Spl)",
            "Fusion:Geck.IsCombatTarget(Self as Actor, Npc as Actor)",
            "Fusion:Geck.IsCurrentFurnitureRef(Self as Actor, Chair)",
            "Fusion:Geck.ModPCMiscStat(\"Bobbleheads Found\", 1)",
            "Fusion:Geck.SetOwnership(Self, FacA)",
            "Fusion:Geck.SetAngle(Self, \"Z\", 90",
            "Fusion:Geck.SetPos(Self, \"X\", 10",
            "(Self as Actor).SetAlpha(0.5)",
            "(Self as Actor).SetAlpha(1",
            "Game.TurnPlayerRadioOn(false)",
            "ResetPipboyManager dropped",
            "(Self as Actor).GetFactionReaction(Npc as Actor)",
            "FacA.SetEnemy(FacB, 0 != 0)",
            "B21_LotW_Script.SetBroadcastState(Self, 0 != 0)",
            "B21_LotW_Script.SetNPCRadio(Self, 1 != 0, Spot)",
            "B21_LotW_Script.SetNPCRadio(Self, 0 != 0, None)",
            "B21_LotW_Script.StartRadioConversation(Spot, Greet)",
            "B21_LotW_Script.StartRadioConversation(Spot, None)",
            "B21_LotW_Companions.SetPlayerTeammate(Npc as Actor, 1 != 0)",
            // A quest's escort stays FO4's plain teammate.
            "(Escort as Actor).SetPlayerTeammate(1 != 0)",
            "B21_LotW_Companions.AddPerk(Self as Actor, Suite, 1)",
            "(Self as Actor).OpenInventory(true)",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        let stub = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let imports = [stub.to_string(), headers.to_string_lossy().into_owned()];
        let compiled = papyrus_core::compiler::compile_source(&psc, &imports, papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);
    }

    fn nvse_context(extends: &str, class: &str) -> fnv_script_native::context::FnvScriptContext {
        use fnv_script_native::context::{FnvScriptContext as NativeContext, SymbolMetadata, TargetMetadata};
        let mut target = TargetMetadata::for_extends(extends);
        for (name, ty) in [("Npc", "Actor"), ("Flst", "FormList"), ("Spot", "ObjectReference")] {
            target.insert_symbol(name, SymbolMetadata::new(name, ty));
        }
        NativeContext {
            function_map: load_native_function_map_for_corpus_record("T", "001000:FalloutNV.esm", "B21_T").unwrap(),
            actor_value_map: load_native_actor_value_map().unwrap(),
            mod_prefix: "B21_T".into(),
            strict: true,
            script_class_name: class.into(),
            target,
            papyrus_extends: extends.into(),
        }
    }

    fn lower_nvse(ctx: &fnv_script_native::context::FnvScriptContext, source: &str) -> String {
        let script = fnv_script_native::parser::parse_script(source).unwrap();
        fnv_script_native::emit::emit_psc(&fnv_script_native::lower::lower(&script, ctx).unwrap())
    }

    #[test]
    fn nvse_syntax_lowers_and_compiles() {
        let ctx = nvse_context("Actor", "B21_T_Nvse");
        let source = "ScriptName T\narray_var arr\narray_var iter\nstring_var s\nstring_var c\nint i\nfloat f\nref r\n\
            Begin OnLoad\n\
            let arr := ar_Construct \"array\"\nlet arr[0] := 5\nlet arr[1] := \"text\"\nlet arr[2] := arr\n\
            let f := arr[0]\nlet s := arr[1]\nlet i := arr[0] + 1\nlet i += 2\nlet f := 2 ^ 3\n\
            let arr := [1, 2, 3]\nlet arr := {\"a\"::1, \"b\"::2}\nlet arr := ar_Map \"a\"::1 \"b\"::2\n\
            let i := ar_Size arr\nar_Append arr 7\nar_Erase arr[0:1]\nar_Erase arr[2]\n\
            let s := \"hp \" + $f\nlet s := $Npc\nlet s := ToString i\nsv_Erase s 0 3\nlet i := sv_Length s\n\
            if eval (ar_Size arr > 0)\n  PrintToConsole \"size %g of %z\" i s\nendif\nMessageEx \"done\"\n\
            while i < 10\n  let i += 1\n  if i == 5\n    continue\n  endif\n  if i == 8\n    break\n  endif\n  let f += i\nloop\n\
            foreach iter <- arr\n  let s := iter[\"key\"]\n  let f := iter[\"value\"]\n  if f > 2\n    break\n  endif\nloop\n\
            foreach c <- s\n  let i += 1\nloop\n\
            let s := TypeOf arr[0]\nlet r := GetEquippedObject 5\nlet i := Npc.GetNumItems\nListAddReference Flst\n\
            let i := Spot.IsReference\nint local := ar_Size arr\nEnd\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "arr = Fusion:NVSE.ar_Assign(arr, Fusion:NVSE.ar_Construct(\"array\"))",
            "Fusion:NVSE.ar_SetAt(arr, 0, 5)",
            "Fusion:NVSE.ar_SetArrayAt(arr, 2, arr)",
            "f = Fusion:NVSE.ar_GetFloatAt(arr, 0)",
            "s = Fusion:NVSE.ar_GetStringAt(arr, 1)",
            "Math.Pow(2, 3)",
            "Fusion:NVSE.ar_List(1, 2, 3)",
            "Fusion:NVSE.ar_Map(\"a\", 1, \"b\", 2)",
            "Fusion:NVSE.ar_Erase(arr, 0, 1)",
            "Fusion:NVSE.ar_Erase(arr, 2)",
            "(\"hp \" + (f as String))",
            "Fusion:NVSE.sv_Construct(\"%n\", Npc)",
            "s = Fusion:NVSE.sv_Erase(s, 0, 3)",
            "Fusion:NVSE.PrintToConsole(Fusion:NVSE.sv_Construct(\"size %g of %z\", i, s))",
            "Fusion:NVSE.MessageEx(\"done\")",
            "While !B21Break1 && (i < 10)",
            "Fusion:NVSE.ar_Keys(B21Array2)",
            "Fusion:NVSE.sv_SubString(B21Text3, B21Index3, 1)",
            "Fusion:NVSE.ar_TypeAt(arr, 0)",
            "Fusion:NVSE.GetEquippedObject(Self as Actor, 5)",
            "Fusion:NVSE.GetNumItems(Npc)",
            "Fusion:NVSE.ListAddReference(Flst as FormList, Self)",
            "Fusion:NVSE.IsReference(Spot)",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert_compiles_against_legends(&psc);
    }

    #[test]
    fn mod_math_commands_lower_and_compile() {
        let ctx = nvse_context("ObjectReference", "B21_T_Math");
        let source = "ScriptName T\nint i\nfloat f\nBegin OnLoad\nset f to 7000 * fsin f * fcos f\nset f to ftan f\n\
            if (LogicalAnd i 3072 == 0)\n  set i to 1\nendif\nlet i := i & (1 << 2)\nlet i := i | (i >> 1)\nset f to rand -.3, .3\nset f to fsin f 1 + ftan f 1\n\
            set i to LogicalXor (LogicalOr i 1) (LogicalNot i)\nset i to LeftShift i 1\nset i to RightShift i 1\nEnd\n";
        let psc = lower_nvse(&ctx, source);
        for expected in ["Math.Sin(f)", "Math.Cos(f)", "Math.Tan(f)", "Math.LogicalAnd(i, 3072)", "Math.LeftShift(1, 2)", "Math.LogicalOr(i, Math.RightShift(i, 1))", "Fusion:NVSE.Rand(",
            "Math.LogicalXor(Math.LogicalOr(i, 1), Math.LogicalNot(i))", "Math.LeftShift(i, 1)", "Math.RightShift(i, 1)", "Math.asin(f)", "Math.atan(f)"] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        // The bundled corpus is vanilla; F4SE's Math (as installed, ahead of it in a real compile) adds the bit natives.
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let f4se = std::env::temp_dir().join(format!("b21_f4se_math_{}", std::process::id()));
        std::fs::create_dir_all(&f4se).unwrap();
        let math = source_vfs::read_to_string(headers.join("Math.psc")).unwrap()
            + "\nint Function LeftShift(int value, int shiftBy) global native\nint Function RightShift(int value, int shiftBy) global native\n\
               int Function LogicalAnd(int arg1, int arg2) global native\nint Function LogicalOr(int arg1, int arg2) global native\n\
               int Function LogicalXor(int arg1, int arg2) global native\nint Function LogicalNot(int arg1) global native\n";
        std::fs::write(f4se.join("Math.psc"), math).unwrap();
        let stub = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let imports = [f4se.to_string_lossy().into_owned(), stub.to_string(), headers.to_string_lossy().into_owned()];
        let compiled = papyrus_core::compiler::compile_source(&psc, &imports, papyrus_core::profile::Game::Fo4, None);
        let _ = std::fs::remove_dir_all(&f4se);
        assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);
    }

    #[test]
    fn unprovided_extender_calls_become_per_statement_stubs() {
        let ctx = nvse_context("ObjectReference", "B21_T_Stub");
        let source = "ScriptName T\nint i\nBegin OnLoad\nSetOnHitEventHandler 1\nlet i := GetLNVersion\nToggleLevelUpMenu 0\n\
            call SomeUdf 1\nif IsLevelUpMenuEnabled\n  set i to 2\nendif\nset i to 3\nEnd\n";
        let psc = lower_nvse(&ctx, source);
        assert_eq!(psc.matches("B21 unconverted: script translation stub").count(), 4, "{psc}");
        for expected in ["JIP LN command 'SetOnHitEventHandler'", "JohnnyGuitar command 'ToggleLevelUpMenu'", "user-defined function command 'SomeUdf'", "i = 3"] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert_compiles_against_legends(&psc);
    }

    #[test]
    fn frontier_and_long15_receipt_statements_lower_and_compile() {
        use fnv_script_native::context::SymbolMetadata;
        let mut ctx = nvse_context("ObjectReference", "B21_T_Receipts");
        for (name, ty) in [("TrunkREF", "ObjectReference"), ("Msg", "Message"), ("CarX", "GlobalVariable"), ("CarY", "GlobalVariable"),
            ("CarZ", "GlobalVariable"), ("Voice", "VoiceType"), ("NpcBase", "ActorBase"), ("World", "WorldSpace"), ("Clim", "Form"), ("LightForm", "Light")] {
            ctx.target.insert_symbol(name, SymbolMetadata::new(name, ty));
        }
        // A klaxon whose script class the run could not learn, and an actor whose base has no script.
        ctx.target.insert_symbol("KlaxonREF", SymbolMetadata::new("KlaxonREF", "ObjectReference"));
        ctx.target.insert_symbol("FatherREF", SymbolMetadata::new("FatherREF", "Actor").with_complete_members());
        let source = "ScriptName T\nref rClone\nref rSource\nref bLight\nfloat CamFOV\nfloat f\nshort s\n\
            Begin OnTriggerEnter Npc Spot\n\
            TrunkREF.setrefname &PCName;'s Items\n\
            if Npc.ActorHasEffect Npc == 1\n  set s to 1\nendif\n\
            set rClone to Spot.placeatme 7\n\
            set bLight to Npc.AttachLight \"Bip01 Spine\" LightForm 0 0 0\nSetLightTraitNumeric bLight 4 f\n\
            SyncPos Spot 0 0 \"PlayerAttach\"\n\
            set f to Npc.GetActorTiltAngle X\nNpc.SetActorTiltAngle x f\nNpc.SetActorVelocity Z f\n\
            set f to Npc.getangle zang\nNpc.setangle x -.6\n\
            set rSource to Spot.GetProjectileRefSource\nSpot.SetProjectileRefSource rSource\n\
            set s to GetPCMiscStat \"Caravan Games Won\"\n\
            if Spot.GetRayCastPos CarX CarY CarZ 0 38 \"probe1\"\n  set s to 2\nendif\n\
            set CamFOV to CamFOV 60\n\
            showmessage Msg,f,f,f,f,f,f,f,f,f\n\
            ModLogPrint 0 \"LoadGame >> %g\" f\n\
            SetActorVoiceType Voice NpcBase\nSetInteractionDisabled 1 Spot\n\
            SetWorldspaceClimate World Clim\nSetWorldspaceImagespace World Clim\n\
            if Npc.HasFlames == 1\n  ShowDialogSubtitles 1\nendif\n\
            set KlaxonREF.state to 1\nset f to KlaxonREF.state\n\
            set FatherREF.HasBeenHired to 1\nset f to FatherREF.IsFollowingDefault\n\
            End\nBegin MenuMode 1076\nEnd\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "Fusion:JIP.SetRefName(TrunkREF, \"&PCName\")", "HasMagicEffect(", "Spot.PlaceAtMe(Game.GetForm(0x00000007)",
            "Fusion:JIP.SetLightTraitNumeric(Game.GetForm(bLight as Int) as Light, 4, f)",
            "Fusion:JIP.SynchronizePosition(Self, Spot, 0, 0", "Fusion:JIP.GetActorTiltAngle(Npc as Actor, \"X\")",
            "Fusion:JIP.SetActorVelocity(Npc as Actor, \"Z\", f)", "GetAngleZ()", "Fusion:Geck.SetAngle(Npc, \"X\", -0.6",
            "Fusion:JIP.SetProjectileRefSource(Spot, rSource)", "Fusion:Geck.GetPCMiscStat(\"Caravan Games Won\")",
            "CarX.SetValue(B21Out", "CamFOV = 60", ".Show(f, f, f, f, f, f, f, f, f)",
            "Fusion:JIP.ModLogPrint(0, Fusion:NVSE.sv_Construct(", "Fusion:JIP.SetActorVoiceType(NpcBase as ActorBase, Voice as VoiceType)",
            "Fusion:JIP.SetInteractionDisabled(Spot, ", "Fusion:JIP.SetWorldspaceClimate(World as WorldSpace, Clim)",
            "Fusion:Geck.HasFlames(Npc)", "Fusion:Geck.ShowDialogSubtitles(1 != 0)",
            "Fusion:NVSE.SetVariable(KlaxonREF, \"stateVar\", 1", "Fusion:NVSE.GetVariable(KlaxonREF, \"stateVar\")",
            "FatherREF.HasBeenHired: the script there no longer declares it",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert!(!psc.contains("OnMenuOpenCloseEvent"), "the empty MenuMode block runs nothing: {psc}");
        assert_compiles_against_legends(&psc);
        // `player.additem 00004240 100`: an eight-digit FormID is a name, bound to its SCRO form like `0008ecf5`.
        let tokens = fnv_script_native::lexer::tokenize("player.additem 00004240 100").unwrap();
        assert!(tokens.iter().any(|token| token.kind == fnv_script_native::lexer::TokenKind::Ident("v00004240".into())), "{tokens:?}");
    }

    #[test]
    fn plugin_version_gates_convert() {
        let ctx = nvse_context("ObjectReference", "B21_T_Gate");
        let source = "ScriptName T\nBegin OnLoad\nif GetNVSEVersionFull < 6.3\n  MessageBoxEx \"old xNVSE\"\nendif\n\
            if GetPluginVersion \"JohnnyGuitarNVSE\" < 518\n  MessageBoxEx \"old JG\"\nendif\n\
            if IsPluginInstalled \"kNVSE\" == 0\n  MessageBoxEx \"no kNVSE\"\nendif\nif GetJIPLNVersion < 57\n  MessageBoxEx \"old JIP\"\nendif\nEnd\n";
        let psc = lower_nvse(&ctx, source);
        for expected in ["Fusion:JIP.GetNVSEVersionFull() < 6.3", "Fusion:NVSE.GetPluginVersion(\"JohnnyGuitarNVSE\") < 518",
            "Fusion:NVSE.IsPluginInstalled(\"kNVSE\")", "Fusion:JIP.GetLNVersion() < 57"] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert_compiles_against_legends(&psc);
    }

    #[test]
    fn file_integrity_checks_pass() {
        let ctx = nvse_context("ObjectReference", "B21_T_Hash");
        let source = "ScriptName T\nstring_var h\nstring_var orig\nint i\nBegin OnLoad\n\
            let h := SHA1File \"Data\\meshes\\sky\\clouds.nif\"\nlet orig := \"576326445D8BF00D5DADE160FBD9D657726F6881\"\n\
            if eval (h != orig)\n  MessageBoxEx \"broken\"\nendif\n\
            if MD5File \"Data\\x.nif\" == \"abc\"\n  set i to 1\nelseif i == 2\n  set i to 3\nelse\n  set i to 4\nendif\n\
            if \"abc\" != MD5File \"Data\\x.nif\"\n  set i to 5\nelseif i == 6\n  set i to 7\nendif\nif h == $i\n  set i to 8\nendif\nEnd\n";
        let psc = lower_nvse(&ctx, source);
        assert_eq!(psc.matches("file-integrity check passes").count(), 3, "{psc}");
        for expected in ["i = 1", "If (i == 6)", "i = 7", "i = 8"] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        for gone in ["broken", "i = 3", "i = 4", "i = 5"] {
            assert!(!psc.contains(gone), "{gone} still in:\n{psc}");
        }
        assert_compiles_against_legends(&psc);
    }

    /// `rCar.IsScripted` in an expression is the `IsScripted/0` entry on the receiver, not a member variable of `rCar`.
    #[test]
    fn receiver_calls_without_arguments_use_the_zero_arity_entry() {
        let ctx = nvse_context("ObjectReference", "B21_T_Arity");
        let psc = lower_nvse(&ctx, "scn T\nref rCar\nBegin OnLoad\nif rCar.IsScripted == 0 || rCar.IsFormValid\n  return\nendif\nEnd\n");
        assert!(psc.contains("Fusion:NVSE.IsScripted(rCar)"), "{psc}");
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert_compiles_against_legends(&psc);
    }

    #[test]
    fn nvse_user_defined_functions_lower_and_compile() {
        let udf_ctx = nvse_context("ObjectReference", "B21_T_Udf");
        let udf = lower_nvse(
            &udf_ctx,
            "scn AddUdf\nint a\nint b\nint total\nBegin Function {a, b}\nlet total := a + b\nif total > 10\n  SetFunctionValue 10\n  return\nendif\nSetFunctionValue total\nEnd\n",
        );
        assert!(udf.contains("Int Function Call(Int a = 0, Int b = 0) Global"), "{udf}");
        assert!(udf.contains("Return B21FunctionValue"), "{udf}");
        assert!(!udf.contains("Int Property"), "{udf}");
        assert_compiles_against_legends(&udf);

        let mut ctx = nvse_context("ObjectReference", "B21_T_Caller");
        ctx.target.insert_udf("AddUdf", "B21_T_Udf");
        let caller = lower_nvse(&ctx, "scn Caller\nint i\nBegin OnLoad\nlet i := call AddUdf 1 2\ncall AddUdf i 3\nEnd\n");
        assert!(caller.contains("i = (B21_T_Udf.Call(1, 2)) as Int"), "{caller}");
        assert!(caller.contains("B21_T_Udf.Call(i, 3)"), "{caller}");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("B21_T_Udf.psc"), &udf).unwrap();
        let stub = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let imports = [dir.path().to_string_lossy().into_owned(), stub.to_string(), headers.to_string_lossy().into_owned()];
        let compiled = papyrus_core::compiler::compile_source(&caller, &imports, papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{caller}", compiled.diagnostics);

        let ctx = nvse_context("ObjectReference", "B21_T_CritUdf");
        let udf = lower_nvse(
            &ctx,
            "scn CritUdf\nref rTarget\nref rAttacker\nref rWeapon\nref rNote\nBegin Function {rAttacker, rWeapon, rNote}\nset rTarget to this\n\
            set rAttacker to rTarget.GetHitAttacker\nif rAttacker == 0\n  return\nendif\nset rWeapon to GetHitWeapon\n\
            if rNote == Flst\n  set rTarget to 0\nendif\nEnd\n",
        );
        for expected in [
            "Function Call(ObjectReference rAttacker = None, Form rWeapon = None, Form rNote = None, ObjectReference B21This = None) Global",
            "rTarget = B21This",
            "Fusion:JIP.GetHitAttacker(rTarget)",
            "Fusion:JIP.GetHitWeapon(B21This)",
        ] {
            assert!(udf.contains(expected), "{expected} missing from:\n{udf}");
        }
        assert_compiles_against_legends(&udf);
    }

    #[test]
    fn nvse_script_constructs_lower_and_compile() {
        let mut ctx = nvse_context("ObjectReference", "B21_T_Constructs");
        ctx.target.insert_udf("OnHitUdf", "B21_T_OnHitUdf");
        let source = "scn T\nshort state\nint iRand\nref r\nref rWeapon\narray_var arr\narray_var entry\n\
            Begin OnTriggerEnter\niRand = 5\nforeach entry <- arr\n  let r := *entry\n  ScriptWait iRand\n  r.PlaceAtMe Flst 1\nloop\n\
            testexpr(let r := Spot)\nEnd\n\
            Begin GameMode\n\
            if GetGameLoaded || GetGameRestarted\n  SetEventHandler \"OnHit\" OnHitUdf \"first\"::Spot \"second\"::r\n\
              RemoveEventHandler \"OnDeath\" OnHitUdf\n  SetOnFastTravelEventHandler OnHitUdf 1\n\
              SetOnProjectileImpactEventHandler OnHitUdf 1 Flst\n  SetGameMainLoopCallback OnHitUdf 15552000 1\nendif\n\
            set r to GetHitAttacker\nset r to Spot.GetHitAttacker\nif GetHitWeapon == rWeapon\n  ScriptWait 3\n  set state to 1\nendif\n\
            if state == 1\n  callafterseconds 2\t(begin Function {}\n    set state to 2\n    callafterseconds 4 (begin function {}\n      set state to 3\n    end)\n  end)\nendif\n\
            End\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "Bool B21ScriptWaiting = False",
            "iRand = 5",
            "r = (Fusion:NVSE.ar_GetFormAt(entry, \"value\") as ObjectReference)",
            "B21ScriptWaiting = True",
            "Utility.Wait(iRand / 60.0)",
            "Utility.Wait(3 / 60.0)",
            "If B21ScriptWaiting",
            "r = Spot",
            "Fusion:NVSE.GetGameLoaded(\"B21_T_Constructs\") || Fusion:NVSE.GetGameRestarted(\"B21_T_Constructs\")",
            "Fusion:NVSE.SetEventHandler(\"OnHit\", \"B21_T_OnHitUdf\", Spot, r)",
            "Fusion:NVSE.RemoveEventHandler(\"OnDeath\", \"B21_T_OnHitUdf\", None, None)",
            "Fusion:JIP.SetOnFastTravelEventHandler(\"B21_T_OnHitUdf\", 1)",
            "Fusion:JIP.SetOnProjectileImpactEventHandler(\"B21_T_OnHitUdf\", 1, Flst)",
            "Fusion:JIP.SetGameMainLoopCallback(\"B21_T_OnHitUdf\", 15552000, 1)",
            "r = Fusion:JIP.GetHitAttacker(Self)",
            "r = Fusion:JIP.GetHitAttacker(Spot)",
            "Fusion:JIP.GetHitWeapon(Self) == rWeapon",
            "CallFunctionNoWait(\"B21Lambda",
            "Function B21Lambda",
            "Utility.Wait(afDelay)",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert_eq!(psc.matches("Function B21Lambda").count(), 2, "{psc}");
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert_compiles_against_legends(&psc);
    }

    #[test]
    fn nova_event_handlers_and_item_commands_lower_and_compile() {
        use fnv_script_native::context::SymbolMetadata;
        let mut ctx = nvse_context("Quest", "B21_T_Events");
        for (name, class) in [("VMS47", "Quest"), ("AZTopic", "Topic")] {
            ctx.target.insert_symbol(name, SymbolMetadata::new(name, class));
        }
        ctx.target.insert_udf("OnActUdf", "B21_T_OnActUdf");
        let source = "scn T\nref r\nint i\nint mask\narray_var items\n\
            Begin GameMode\n\
            SetEventHandler \"OnActivate\" OnActUdf \"First\" :: ( Spot )\n\
            SetEventHandler \"ShowOff:OnDisplayObjective\" OnActUdf\n\
            SetOnDialogTopicEventHandler OnActUdf 1 AZTopic\n\
            SetOnCriticalHitEventHandler OnActUdf 1 Npc\n\
            SetOnCompleteQuestEventHandler 1 OnActUdf 0 VMS47\n\
            SetOnQuestStageEventHandler OnActUdf 1 VMS47 100\n\
            set r to Npc.GetCurrentStablePackage\nset mask to Npc.GetEquippedItemsAsBitMask\n\
            if eval (Npc.GetEquippedItemsAsBitMask & 32)\n  Npc.CrippleLimb 2\nendif\n\
            let items := Npc.GetAllItems\nlet items := GetAllGameRadios\nlet r := Flst.GetWeight\n\
            End\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "Fusion:NVSE.SetEventHandler(\"OnActivate\", \"B21_T_OnActUdf\", Spot, None)",
            "Fusion:NVSE.SetEventHandler(\"ShowOff:OnDisplayObjective\", \"B21_T_OnActUdf\", None, None)",
            "Fusion:JIP.SetOnDialogTopicEventHandler(\"B21_T_OnActUdf\", 1, AZTopic)",
            "Fusion:JIP.SetOnCriticalHitEventHandler(\"B21_T_OnActUdf\", 1, Npc)",
            "Fusion:JohnnyGuitar.SetJohnnyOnCompleteQuestEventHandler(\"B21_T_OnActUdf\", 1, VMS47)",
            "Fusion:JIP.SetOnQuestStageEventHandler(\"B21_T_OnActUdf\", 1, VMS47, 100)",
            "(Npc as Actor).GetCurrentPackage()",
            "Fusion:JIP.GetEquippedItemsAsBitMask(Npc as Actor)",
            "Fusion:JIP.CrippleLimb(Npc as Actor, 2)",
            "Fusion:JIP.GetAllItems(Npc)",
            "Fusion:JohnnyGuitar.GetAllGameRadios()",
            "Flst.GetBaseObject().GetWeight()",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
    }

    #[test]
    fn get_script_refs_and_by_name_variables_pick_their_natives() {
        let mut ctx = nvse_context("ObjectReference", "B21_T_ScriptRef");
        ctx.target.insert_symbol("ScriptList", fnv_script_native::context::SymbolMetadata::new("ScriptList", "FormList"));
        ctx.target.insert_script_list("ScriptList", vec!["B21_T_A".into()]);
        let source = "scn T\nref rScript\nBegin OnLoad\nset rScript to Spot.GetScript\n\
            if ListGetFormIndex ScriptList rScript < 0\n  return\nendif\nEnd\n";
        let psc = lower_nvse(&ctx, source);
        assert!(psc.contains("String Property rScript"), "{psc}");
        assert!(psc.contains("rScript = Fusion:NVSE.GetScript(Spot)"), "{psc}");
        assert_compiles_against_legends(&psc);

        let ctx = nvse_context("ObjectReference", "B21_T_FormVars");
        let source = "scn T\nref r\nBegin OnLoad\nset Spot.Holder to Npc\nset Spot.Holder to r\nset r to Spot.Holder\nset Spot.Count to 1\nEnd\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "Fusion:NVSE.SetVariableForm(Spot, \"Holder\", Npc)",
            "Fusion:NVSE.SetVariableForm(Spot, \"Holder\", r)",
            "r = (Fusion:NVSE.GetVariableForm(Spot, \"Holder\") as ObjectReference)",
            "Fusion:NVSE.SetVariable(Spot, \"Count\", 1)",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert_compiles_against_legends(&psc);
    }

    #[test]
    fn nvse_lane_constructs_lower_and_compile() {
        let mut ctx = nvse_context("ObjectReference", "B21_T_Lanes");
        ctx.target.insert_udf("OtherScript", "B21_T_Other");
        ctx.target.insert_udf("ScrapUdf", "B21_T_Scrap");
        ctx.target.insert_symbol("ScriptList", fnv_script_native::context::SymbolMetadata::new("ScriptList", "FormList"));
        ctx.target.insert_script_list("ScriptList", vec!["B21_T_A".into(), "B21_T_Other".into()]);
        ctx.target.source_plugin = Some("TheFrontier.esm".into());
        let source = "scn T\nfloat cx\nfloat cy\nint cz\nint i\nfloat f\nstring_var sName\nref item\narray_var arr\n\
            Begin OnLoad\n\
            foreach item <- Spot\n  if item.IsEquipped\n    item.SetCurrentHealth 50\n  endif\n  set f to item.GetCurrentHealth\nloop\n\
            let sName := Spot.GetScript\nif sName == OtherScript\n  set i to 1\nendif\n\
            if ListGetFormIndex ScriptList sName >= 0\n  set i to 2\nendif\n\
            if Spot.IsReference == 0\n  set i to Spot.IsReference + 1\nendif\n\
            set i to GetPCFastTravelled\n\
            if Spot.GetRayCastPos cx cy cz 0 38 \"probe1\"\n  set f to cx\nelse\n  set f to 0\nendif\n\
            GetCameraTranslation cx cy cz 0\n\
            if Spot.HasVariable \"Waiting\"\n  Spot.SetVariable \"Waiting\" 1\nendif\nset f to Spot.GetVariable \"Waiting\"\n\
            set f to GetArrayValue arr 0\n\
            SetScriptDisabled OtherScript 1\nSpot.SetScript OtherScript\nShowTextInputMenu ScrapUdf 600 300 \"Name:\"\n\
            if GetSelfModIndex == 3\n  set i to 3\nendif\n\
            CallAfterSeconds 0.5 ({} => Spot.Disable)\n\
            End\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "Fusion:NVSE.GetInventoryItemHealth(",
            "Fusion:NVSE.SetInventoryItemHealth(",
            "as Actor).IsEquipped(",
            "sName = Fusion:NVSE.GetScript(Spot)",
            "(sName == \"B21_T_Other\")",
            "Fusion:NVSE.sv_Find(\"|B21_T_A|B21_T_Other|\", \"|\" + sName + \"|\")",
            "(Fusion:NVSE.IsReference(Spot) as Int) == 0",
            "(Fusion:NVSE.IsReference(Spot) as Int) + 1",
            "i = Fusion:JIP.GetPCFastTravelled(Self)",
            "= Fusion:JIP.GetRayCastPos(Spot, 0, 38, \"probe1\")",
            ".Length >= 3",
            "cz = B21Out",
            "= Fusion:JohnnyGuitar.GetCameraTranslation(",
            "Fusion:NVSE.HasVariable(Spot, \"Waiting\")",
            "Fusion:NVSE.SetVariable(Spot, \"Waiting\", 1)",
            "f = Fusion:NVSE.GetVariable(Spot, \"Waiting\")",
            "f = Fusion:NVSE.ar_GetFloatAt(arr, 0)",
            "Fusion:JIP.SetScriptDisabled(\"B21_T_Other\", ",
            "Fusion:NVSE.SetScript(\"B21_T_Other\", Spot)",
            "Fusion:JIP.ShowTextInputMenu(\"B21_T_Scrap\", 600",
            "Fusion:JIP.GetSelfModIndex(\"TheFrontier.esm\")",
            "Function B21Lambda",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert_compiles_against_legends(&psc);
    }

    /// JIP IsRefInList returns an index (-1 absent, a ref's base form counts), and a MessageBoxEx text without values
    /// still expands %r through sv_Construct.
    #[test]
    fn is_ref_in_list_index_and_format_escapes_lower_and_compile() {
        let ctx = nvse_context("ObjectReference", "B21_T_Frontier");
        let source = "scn T\nref rThisRef\nint i\nBegin OnLoad\n\
            if IsRefInList Flst rThisRef > -1\n  set i to 1\nendif\n\
            set i to rThisRef.IsRefInList Flst\n\
            MessageBoxEx \"ERROR: Vehicle file not found.%rThank you\"\nMessageEx \"plain\"\nEnd\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "If ((Math.Max((Flst as FormList).Find(rThisRef), (Flst as FormList).Find((rThisRef as ObjectReference).GetBaseObject())) as Int) > -1)",
            "i = (Math.Max((Flst as FormList).Find(rThisRef), (Flst as FormList).Find(rThisRef.GetBaseObject())) as Int)",
            "Fusion:NVSE.MessageBoxEx(Fusion:NVSE.sv_Construct(\"ERROR: Vehicle file not found.%rThank you\"))",
            "Fusion:NVSE.MessageEx(\"plain\")",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("HasForm"), "{psc}");
        assert_compiles_against_legends(&psc);
    }

    /// A condition lambda becomes a Bool member function passed by name with Self.
    #[test]
    fn knvse_animation_commands_lower_and_compile() {
        let mut ctx = nvse_context("Actor", "B21_T_Knvse");
        ctx.target.insert_symbol("Gun", fnv_script_native::context::SymbolMetadata::new("Gun", "Weapon"));
        let source = r#"ScriptName T
ref rWeapon
array_var aAttributes
Begin OnLoad
Player.SetActorAnimationPath 0 1 "characters\_male\ATTT\LH\pa1hpequip.kf" 1 ({} => (Player.GetEquippedObject 5 == rWeapon))
SetActorAnimationPath 0 0 "characters\_male\TNW_1P_1H_2HL"
SetWeaponAnimationPath Gun 1 1 "characters\_male\TNW\2hhattackspin.kf"
Npc.PlayAnimationPath "TNW0S.kf" 0
Player.ActivateAnim "TNW3S.kf" 0
Player.DeactivateAnim "TNW3S.kf"
Npc.ForceStopIdle
if Player.IsAnimPlayingAlt Aim
  let aAttributes := GetAnimationAttributes "TNW0S.kf"
  SetAnimTextKeys "TNW0S.kf" aAttributes aAttributes
endif
let fTime := Player.GetAnimTextKeyTime "TNW0S.kf" "Hit"
AddAnimTextKey "TNW0S.kf" 0.5 "Hit"
RemoveAnimTextKey "TNW0S.kf" 0
Npc.LoadAnimation "TNW0S.kf"
CreateIdleAnimForm "TNW0S.kf"
CopyAnimationsToForm Gun Npc
Npc.ForcePlayIdle IdleX
Npc.PlayGroupAlt Equip 1
Spot.PlayAnimSequenceEx "Open"
End
"#;
        let source = source.replacen("array_var aAttributes\n", "array_var aAttributes\nfloat fTime\n", 1);
        ctx.target.insert_symbol("IdleX", fnv_script_native::context::SymbolMetadata::new("IdleX", "Idle"));
        let psc = lower_nvse(&ctx, &source);
        for expected in [
            r#"Fusion:kNVSE.GetAnimTextKeyTime(Game.GetPlayer() as Actor, "TNW0S.kf", "Hit")"#,
            r#"Fusion:kNVSE.AddAnimTextKey("TNW0S.kf", 0.5, "Hit")"#,
            r#"Fusion:kNVSE.RemoveAnimTextKey("TNW0S.kf", 0)"#,
            r#"Fusion:kNVSE.LoadAnimation(Npc as Actor, "TNW0S.kf", 0)"#,
            r#"Fusion:kNVSE.CreateIdleAnimForm("TNW0S.kf", 0)"#,
            "Fusion:kNVSE.CopyAnimationsToForm(Gun, Npc)",
            "(Npc as Actor).PlayIdle(IdleX as Idle)",
            r#"Spot.PlayGamebryoAnimation("Open", true)"#,
            r#"Fusion:kNVSE.SetActorAnimationPath(Game.GetPlayer() as Actor, 0, 1, "characters\\_male\\ATTT\\LH\\pa1hpequip.kf", 1, Self, "B21Lambda1")"#,
            r#"Fusion:kNVSE.SetActorAnimationPath(None, 0, 0, "characters\\_male\\TNW_1P_1H_2HL", 0, None, "")"#,
            "Bool Function B21Lambda1()\n    Return ((Fusion:NVSE.GetEquippedObject(Game.GetPlayer() as Actor, 5) == rWeapon)) as Bool",
            "Fusion:kNVSE.SetWeaponAnimationPath(Gun, 1, 1, ",
            r#"Fusion:kNVSE.PlayAnimationPath(Npc as Actor, "TNW0S.kf", 0)"#,
            r#"Fusion:kNVSE.ActivateAnim(Game.GetPlayer() as Actor, "TNW3S.kf", 0)"#,
            r#"Fusion:kNVSE.DeactivateAnim(Game.GetPlayer() as Actor, "TNW3S.kf", 0)"#,
            r#"(Npc as ObjectReference).PlayAnimation("IdleStop")"#,
            r#"Fusion:Geck.IsAnimPlaying(Game.GetPlayer(), "Aim")"#,
            r#"Fusion:kNVSE.GetAnimationAttributes("TNW0S.kf")"#,
            r#"Fusion:kNVSE.SetAnimTextKeys("TNW0S.kf", aAttributes, aAttributes, -1)"#,
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert_compiles_against_legends(&psc);
    }

    #[test]
    fn another_millenia_weapon_and_list_commands_lower_and_compile() {
        use fnv_script_native::context::SymbolMetadata;
        let mut ctx = nvse_context("Quest", "B21_T_AM");
        ctx.target.insert_udf("AMmgrSwapDownUDF", "B21_T_Down");
        ctx.target.insert_udf("AMmgrSwapUpUDF", "B21_T_Up");
        for (name, ty) in [("arcWeapDE", "Weapon"), ("NVDLC02PerkGruntWeapons", "FormList"), ("arcWithAmmoMp7Loot", "LeveledItem")] {
            ctx.target.insert_symbol(name, SymbolMetadata::new(name, ty));
        }
        let source = "scn T\nint iSkill\nref rList\n\
            Begin GameMode\n\
            SetValueAlt arcWeapDE 325\n\
            SetWeaponSkill 33, arcWeapDE\n\
            SetWeaponRequiredSkill iSkill, arcWeapDE\n\
            ListRemoveForm NVDLC02PerkGruntWeapons arcWeapDE\n\
            SetRepairList rList arcWeapDE\n\
            SetAmmo rList arcWeapDE\n\
            LListClear arcWithAmmoMp7Loot\n\
            SetOnControlDownEventHandler AMmgrSwapDownUDF 1 5\n\
            SetOnControlUpEventHandler AMmgrSwapUpUDF 1 5\n\
            End\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "arcWeapDE.SetGoldValue(325)",
            "Fusion:NVSE.SetWeaponSkill(33, arcWeapDE)",
            "Fusion:NVSE.SetWeaponRequiredSkill(iSkill, arcWeapDE)",
            "Fusion:NVSE.ListRemoveForm(NVDLC02PerkGruntWeapons as FormList, arcWeapDE)",
            "Fusion:NVSE.SetRepairList(rList as FormList, arcWeapDE)",
            "(rList as FormList).GetAt(0) as Ammo",
            "Fusion:JIP.LeveledListClear(arcWithAmmoMp7Loot)",
            "Fusion:JIP.SetOnControlDownEventHandler(\"B21_T_Down\", 1, 5)",
            "Fusion:JIP.SetOnControlUpEventHandler(\"B21_T_Up\", 1, 5)",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        let dir = tempfile::tempdir().unwrap();
        f4se_extended_headers(dir.path());
        let stub = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let imports = [dir.path().to_string_lossy().into_owned(), stub.to_string(), headers.to_string_lossy().into_owned()];
        let compiled = papyrus_core::compiler::compile_source(&psc, &imports, papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);
    }

    #[test]
    fn nvse_titans_handlers_lower_and_compile() {
        let mut ctx = nvse_context("Quest", "B21_T_Preload");
        ctx.target.insert_udf("TNWUDF", "B21_T_Udf");
        ctx.target.insert_udf("TNWMenuOpen", "B21_T_MenuOpen");
        ctx.target.insert_symbol("VEnding", fnv_script_native::context::SymbolMetadata::new("VEnding", "Quest"));
        let source = "scn T\nint iKey\nint iState\n\
            Begin GameMode\n\
            SetOnPlayGroupEventHandler (Begin Function {int iGroup}\n  if iGroup == 2\n    CallAfterFrames 3 TNWUDF 2 (2 + iGroup)\n  endif\nEnd) 1 Npc Equip\n\
            SetOnCrippledLimbEventHandler (Begin Function {int iLimb}\n  if iLimb == 4\n    Npc.SetScale 1\n  endif\nEnd) 1 Npc\n\
            SetEventHandler \"TNWSlidesStartEvent\" (Begin Function {}\n  Npc.SetScale 1\nEnd)\n\
            SetJohnnyOnStartQuestEventHandler 1 ({ref rQuest} => DispatchEventAlt \"TNWSlidesStartEvent\") 0 VEnding\n\
            SetJohnnyOnStopQuestEventHandler 1 TNWUDF 0 VEnding\n\
            SetJohnnyOnRenderUpdateEventHandler 1 TNWUDF 0\nSetJohnnyOnRenderUpdateEventHandler 1 TNWMenuOpen 0 1\n\
            SetOnAnimActionEventHandler (Begin Function {int iAction}\n  if iAction == 9\n    Npc.SetScale 1\n  endif\nEnd) 1 Npc 9\n\
            SetOnMenuOpenEventHandler TNWMenuOpen 1 1002\nSetOnMenuCloseEventHandler TNWMenuOpen 1 1023\n\
            SetOnControlDownEventHandler TNWUDF 1 14\n\
            CallAfterFrames 1 ({} => iState = 1) 1\n\
            CallWhen (Begin Function {}\n  set iState to 2\nEnd) ({} => Npc.GetDead == 0)\n\
            CallWhile ({} => Npc.SetScale 1) ({} => iState == 2)\n\
            iKey = 3\nWhile -1 < (iKey -= 1)\n  set iState to iKey\nloop\n\
            End\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "Fusion:JIP.SetOnPlayGroupEventHandler(\"B21_T_Preload.B21Lambda",
            ", 1, Npc, \"Equip\")",
            "Fusion:JIP.SetOnCrippledLimbEventHandler(\"B21_T_Preload.B21Lambda",
            "Fusion:NVSE.SetEventHandler(\"TNWSlidesStartEvent\", \"B21_T_Preload.B21Lambda",
            "Fusion:JohnnyGuitar.SetJohnnyOnStartQuestEventHandler(\"B21_T_Preload.B21Lambda",
            "Fusion:JohnnyGuitar.SetJohnnyOnStopQuestEventHandler(\"B21_T_Udf\", 1, VEnding)",
            "Fusion:JohnnyGuitar.SetJohnnyOnRenderUpdateEventHandler(\"B21_T_Udf\", 1, 0)",
            "Fusion:JohnnyGuitar.SetJohnnyOnRenderUpdateEventHandler(\"B21_T_MenuOpen\", 1, 1)",
            "Fusion:JIP.SetOnAnimActionEventHandler(\"B21_T_Preload.B21Lambda",
            ", 1, Npc, 9)",
            "Fusion:JIP.SetOnMenuOpenEventHandler(\"B21_T_MenuOpen\", 1, 1002)",
            "Fusion:JIP.SetOnControlDownEventHandler(\"B21_T_Udf\", 1, 14)",
            "Fusion:NVSE.DispatchEventAlt(\"TNWSlidesStartEvent\")",
            "Function B21Lambda1(Int B21Arg_iGroup) Global",
            "Utility.CallGlobalFunctionNoWait(\"B21_T_Preload\", \"B21Lambda",
            "B21_T_Udf.Call(B21Arg0)",
            "Utility.Wait(afDelay)",
            "Utility.Wait(0.0166667)",
            "CallFunctionNoWait(\"B21Lambda",
            "iKey = (iKey - 1)",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("B21_T_Udf.psc"), "ScriptName B21_T_Udf\nFunction Call(Int a = 0) Global\nEndFunction\n").unwrap();
        let stub = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let imports = [dir.path().to_string_lossy().into_owned(), stub.to_string(), headers.to_string_lossy().into_owned()];
        let compiled = papyrus_core::compiler::compile_source(&psc, &imports, papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);

        // In a UDF the deferred lambda is a Global function given the UDF's variables it reads.
        let udf_ctx = nvse_context("ObjectReference", "B21_T_Equip");
        let udf = lower_nvse(
            &udf_ctx,
            "scn TNWEquip\nref rActor\nref rForm\nBegin Function {rActor, rForm}\nCallAfterFrames 2 ({} => rActor.SetScale 1)\n\
            CallAfterSeconds 0.5 (Begin Function {}\n  rActor.MoveTo Npc\nEnd)\nEnd\n",
        );
        for expected in ["Function B21Lambda", "Global", "(Float afDelay, ObjectReference rActor) Global", "Utility.CallGlobalFunctionNoWait(\"B21_T_Equip\", \"B21Lambda"] {
            assert!(udf.contains(expected), "{expected} missing from:\n{udf}");
        }
        assert_compiles_against_legends(&udf);
    }

    #[test]
    fn udf_text_becomes_a_fnvudf_script_with_a_global_call_and_run_time_form_locals() {
        let context = serde_json::json!({"eid": "Udf", "fields": []});
        let source = "scn EFOV_SC2\nint a\nfloat b\nBegin Function {a, b}\nif a > 1\n  SetFunctionValue a\n  return\nendif\nSetFunctionValue 0\nEnd\n";
        let class = crate::runner::udf_script_name(r"EFOV\EFOV_SC2.txt");
        let translated = crate::script_synthesizer::translate_udf_text(source, &context, "B21_T", "000800:FalloutNV.esm", &class).unwrap();
        assert!(translated.body.contains("ScriptName FNVUDF:EFOV_EFOV_SC2"), "{}", translated.body);
        assert!(translated.body.contains("Int Function Call(Int a = 0, Float b = 0.0) Global"), "{}", translated.body);
        assert_eq!(translated.losses, 0, "{}", translated.body);
        let bare = crate::script_synthesizer::translate_udf_text("short x\nlet x := 1\n", &context, "B21_T", "000800:FalloutNV.esm", "FNVUDF:Bare").unwrap();
        assert!(bare.body.contains("Function Call() Global"), "{}", bare.body);

        // A UDF that names forms resolves them as locals of `Call`, since a Global function has no properties.
        let context = serde_json::json!({
            "eid": "Udf", "fields": [{"SCRO": "000801:FNV.esm"}],
            "__source_form_symbols": {"somemisc": {"form_key": "000801:FNV.esm", "signature": "MISC"}},
            "__mapped_form_keys": {"000801:FNV.esm": "000801:FNV.esm"},
        });
        let source = "int a\nBegin Function {a}\nplayer.AddItem SomeMisc a\nEnd\n";
        let translated = crate::script_synthesizer::translate_udf_text(source, &context, "B21_T", "000800:FNV.esm", "FNVUDF:Forms").unwrap();
        assert!(translated.body.contains("    MiscObject SomeMisc = Game.GetFormFromFile(0x000801, \"FNV.esm\") as MiscObject"), "{}", translated.body);
        assert!(!translated.body.contains("Property"), "{}", translated.body);
        assert!(translated.body.find("GetFormFromFile").unwrap() < translated.body.find("AddItem").unwrap(), "{}", translated.body);
        assert_compiles_against_legends(&translated.body);
    }

    #[test]
    fn call_on_a_string_variable_or_compile_script_lowers_to_call_global_function() {
        let ctx = nvse_context("ObjectReference", "B21_T_Caller");
        let caller = lower_nvse(&ctx, "scn Caller
string_var udf
int i
Begin OnLoad
let i := call udf 1 2.5
call udf i
End
");
        assert!(caller.contains("Var[] B21UdfArgs1 = new Var[2]"), "{caller}");
        assert!(caller.contains("B21UdfArgs1[1] = 2.5"), "{caller}");
        assert!(caller.contains("i = (Utility.CallGlobalFunction(udf, \"Call\", B21UdfArgs1)) as Int"), "{caller}");
        assert!(caller.contains("Var[] B21UdfArgs2 = new Var[1]"), "{caller}");
        assert!(caller.find("B21UdfArgs1[0]").unwrap() < caller.find("i = (Utility").unwrap(), "{caller}");
        assert_compiles_against_legends(&caller);

        let caller = lower_nvse(
            &ctx,
            "scn Caller\nint iPOV\nint iFOVw\nint i2F\nint i3O\nBegin OnLoad\n\
            int iFOVf = Call (CompileScript \"EFOV\\EFOV_SC2.txt\") iPOV iFOVw i2F i3O\nEnd\n",
        );
        assert!(caller.contains("Utility.CallGlobalFunction(Fusion:NVSE.CompileScript("), "{caller}");
        assert!(caller.contains("Var[] B21UdfArgs1 = new Var[4]"), "{caller}");
        assert!(caller.contains("B21UdfArgs1[3] = i3O"), "{caller}");
        assert!(caller.contains("\"Call\", B21UdfArgs1)"), "{caller}");
        assert!(!caller.contains("B21 unconverted"), "{caller}");
        assert_compiles_against_legends(&caller);
    }

    /// Three AnhNVSE commands Fallout 4 cannot express become a comment, not a receipt.
    #[test]
    fn anhnvse_commands_lower_and_compile() {
        let ctx = nvse_context("ObjectReference", "B21_T_Anh");
        let source = "scn T\nfloat f\nint i\nstring_var s\narray_var v\narray_var q\nref r\n\
            Begin OnLoad\n\
            let v := V3NormalizeAlt q\nlet q := QInterpolateAlt q q 0.5 1\nset f to V3Dotproduct v v\n\
            set f to DegToRad 90\nset f to Ar_Max v\nset f to Sinh 1\n\
            let s := Sv_PadStart \"7\" 3 \"0\"\nlet s := ScancodeToChar 57\nlet s := ArrayToString v\n\
            SetWeaponRumbleDuration 0.5\nSetWeaponRumbleDuration 0.5 Spot\nSetWeaponAnimShotsPerSec 4\nSetWeaponAnimReloadTime 2 Spot\n\
            SetWeaponAnimJamTime 1\nSetWeaponFireDelayMin 1 Spot\nSetWeaponFireDelayMax 2\n\
            set i to GetZoneLevel Flst\nset r to GetZoneOwner Flst\nSetZoneOwner Flst\nSetZoneOwner Flst Npc\nSetZoneMinLevel Flst 5\n\
            set f to GetCameraFOV 1\nset i to GetArmorARAlt\nSetArmorARAlt 3 Spot\nSpot.UpdateTubeMesh \"Tube\" 8 v v v\n\
            End\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "Fusion:Anh.V3NormalizeAlt(",
            "Fusion:Anh.QInterpolateAlt(",
            "Fusion:Anh.DegToRad(90",
            "Fusion:Anh.Ar_Max(v)",
            "Fusion:NVSE.Sinh(1)",
            "Fusion:Anh.Sv_PadStart(\"7\", 3, \"0\")",
            "Fusion:Anh.ScancodeToChar(57)",
            "Fusion:Anh.SetWeaponRumbleDuration(0.5, Self)",
            "Fusion:Anh.SetWeaponRumbleDuration(0.5, Spot)",
            "Fusion:Anh.SetWeaponAnimReloadTime(2, Spot)",
            "SetWeaponAnimJamTime dropped:",
            "SetWeaponFireDelayMin dropped:",
            "SetWeaponFireDelayMax dropped:",
            "Fusion:Anh.GetZoneOwner(Flst)",
            "Fusion:Anh.SetZoneOwner(Flst)",
            "Fusion:Anh.SetZoneOwner(Flst, Npc)",
            "Fusion:Anh.GetCameraFOV(1)",
            "Fusion:Anh.GetArmorARAlt(Self)",
            "Fusion:Anh.SetArmorARAlt(3, Spot)",
            "Fusion:Anh.UpdateTubeMesh(Spot, \"Tube\", 8, v, v, v)",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert_compiles_against_legends(&psc);
    }

    /// The fixtures are the library's script copies.
    #[test]
    fn nvse_map_entries_name_declared_library_functions() {
        let fixtures = [
            ("NVSE", include_str!("../../conversion/src/test_fixtures/legends_natives/Fusion/NVSE.psc"), 300),
            ("JIP", include_str!("../../conversion/src/test_fixtures/legends_natives/Fusion/JIP.psc"), 60),
            ("JohnnyGuitar", include_str!("../../conversion/src/test_fixtures/legends_natives/Fusion/JohnnyGuitar.psc"), 20),
            ("SUP", include_str!("../../conversion/src/test_fixtures/legends_natives/Fusion/SUP.psc"), 5),
            ("Anh", include_str!("../../conversion/src/test_fixtures/legends_natives/Fusion/Anh.psc"), 40),
        ];
        let yaml = include_str!("data/nvse_script_functions.yaml");
        for (namespace, psc, minimum) in fixtures {
            let psc = psc.to_ascii_lowercase();
            let prefix = format!("papyrus: \"Fusion:{namespace}.");
            let mut count = 0;
            for template in yaml.lines().filter_map(|line| line.trim().strip_prefix(prefix.as_str())) {
                let name = template.split('(').next().unwrap().to_ascii_lowercase();
                assert!(psc.contains(&format!("function {name}(")), "Fusion:{namespace}.{name} is not declared in {namespace}.psc");
                count += 1;
            }
            assert!(count > minimum, "{namespace}: {count}");
        }
    }

    /// The bundled vanilla headers with the fixtures' F4SE declarations appended (`Form.SetName`, `InstanceData`, ...).
    fn f4se_extended_headers(dir: &std::path::Path) {
        let extensions = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/f4se_extensions");
        let corpus = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        for entry in std::fs::read_dir(extensions).unwrap() {
            let path = entry.unwrap().path();
            let file = path.file_name().unwrap().to_string_lossy().into_owned();
            match file.strip_suffix(".f4se") {
                Some(class) => {
                    let vanilla = source_vfs::read_to_string(corpus.join(format!("{class}.psc"))).unwrap();
                    let appended = format!("{vanilla}\n{}", source_vfs::read_to_string(&path).unwrap());
                    std::fs::write(dir.join(format!("{class}.psc")), appended).unwrap();
                }
                None => {
                    source_vfs::copy(&path, dir.join(&file)).unwrap();
                }
            }
        }
    }

    #[test]
    fn extender_map_entries_lower_and_compile() {
        use fnv_script_native::context::SymbolMetadata;
        let yaml = include_str!("data/nvse_script_functions.yaml");
        let mut ctx = nvse_context("ObjectReference", "B21_T_Extender");
        for (name, ty) in [("Frm", "Form"), ("Qst", "Quest"), ("Fac", "Faction"), ("Strength", "ActorValue")] {
            ctx.target.insert_symbol(name, SymbolMetadata::new(name, ty));
        }
        let mut entries: Vec<(String, Vec<String>, bool)> = Vec::new();
        for block in yaml.split("\n\n") {
            let mut lines = block.lines().filter(|line| !line.starts_with('#'));
            let Some(name) = lines.next().and_then(|line| line.strip_suffix(':')) else { continue };
            let body: Vec<&str> = lines.collect();
            let Some(kinds) = body.iter().find_map(|line| line.trim().strip_prefix("arg_kinds: [")) else { continue };
            let kinds = kinds.trim_end_matches(']').split(", ").filter(|kind| !kind.is_empty()).map(str::to_string).collect();
            entries.push((name.to_string(), kinds, body.iter().any(|line| line.contains("{self}"))));
        }
        assert!(entries.len() > 700, "{}", entries.len());
        let header = "ScriptName T\narray_var arr\nstring_var s\nint i\nfloat f\nref r\n";
        let (mut failures, mut statements) = (Vec::new(), Vec::new());
        for (name, kinds, uses_self) in &entries {
            let args: Vec<&str> = kinds.iter().map(|kind| match kind.as_str() {
                "int" | "bool" | "ignored" | "var" => "1",
                "float" => "1.5",
                "string" | "format" => "\"s\"",
                "video" => "\"a.bik\"",
                "formkey" => "Frm",
                "object_reference" => "Spot",
                "name" => "SomeUdf",
                "array" => "arr",
                "quest" => "Qst",
                "faction" => "Fac",
                "actor_value" => "Strength",
                "axis" => "X",
                other => panic!("{name}: no sample argument for kind {other}"),
            }).collect();
            let command = name.split('/').next().unwrap();
            let statement = format!("{}{command} {}", if *uses_self { "Spot." } else { "" }, args.join(" "));
            let source = format!("{header}Begin OnLoad\n{statement}\nEnd\n");
            match fnv_script_native::parser::parse_script(&source)
                .map_err(|error| error.to_string())
                .and_then(|script| fnv_script_native::lower::lower(&script, &ctx).map_err(|error| error.to_string()))
            {
                Ok(lowered) if !fnv_script_native::emit::emit_psc(&lowered).contains("B21 unconverted") => statements.push(statement),
                Ok(_) => failures.push(format!("{statement}: stubbed")),
                Err(error) => failures.push(format!("{statement}: {error}")),
            }
        }
        assert!(failures.is_empty(), "{} of {} entries do not lower:\n{}", failures.len(), entries.len(), failures.join("\n"));
        let source = format!("{header}Begin OnLoad\n{}\nEnd\n", statements.join("\n"));
        let psc = lower_nvse(&ctx, &source);
        let dir = tempfile::tempdir().unwrap();
        f4se_extended_headers(dir.path());
        let stub = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let imports = [dir.path().to_string_lossy().into_owned(), stub.to_string(), headers.to_string_lossy().into_owned()];
        let compiled = papyrus_core::compiler::compile_source(&psc, &imports, papyrus_core::profile::Game::Fo4, None);
        let numbered = psc.lines().enumerate().map(|(i, line)| format!("{:5} {line}", i + 1)).collect::<Vec<_>>().join("\n");
        assert!(compiled.ok, "{:#?}\n{numbered}", compiled.diagnostics);
    }

    fn lower_with_corpus_map(extends: &str, symbols: &[(&str, &str)], source: &str) -> String {
        use fnv_script_native::context::{FnvScriptContext as NativeContext, SymbolMetadata, TargetMetadata};
        let mut target = TargetMetadata::for_extends(extends);
        for (name, ty) in symbols {
            target.insert_symbol(name, SymbolMetadata::new(*name, *ty));
        }
        let ctx = NativeContext {
            function_map: NativeFunctionMap::from_yaml(&complete_function_map_yaml(Some(&corpus_adapters(true)))).unwrap(),
            actor_value_map: load_native_actor_value_map().unwrap(),
            mod_prefix: "B21_T".into(),
            strict: true,
            script_class_name: "B21_T_Geck".into(),
            target,
            papyrus_extends: extends.into(),
        };
        let script = fnv_script_native::parser::parse_script(source).unwrap();
        fnv_script_native::emit::emit_psc(&fnv_script_native::lower::lower(&script, &ctx).unwrap())
    }

    fn assert_compiles_against_legends(psc: &str) {
        let stub = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let imports = [stub.to_string(), headers.to_string_lossy().into_owned()];
        let compiled = papyrus_core::compiler::compile_source(psc, &imports, papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);
    }

    #[test]
    fn bare_assignment_takes_the_command_arguments() {
        let source = "ScriptName T\nint iMask\nBegin GameMode\nif iMask == (SetBit iMask, 8)\niMask = ClearBit iMask, 8\nendif\nEnd\n";
        let psc = lower_with_corpus_map("ObjectReference", &[], source);
        assert!(psc.contains("iMask = Fusion:NVSE.ClearBit(iMask, 8)"), "{psc}");
        assert_compiles_against_legends(&psc);
    }

    #[test]
    fn minigame_calls_lower_to_legends_natives() {
        let symbols = [("CaravanDeckNash", "FormList"), ("TheTopsCasinoData", "FormList"), ("GomorrahCasinoData", "FormList")];
        let source = "ScriptName T\nshort s\nBegin GameMode\n\
            showcaravanmenu CaravanDeckNash 1 .25\nShowBlackjackMenuParams TheTopsCasinoData 1 200 0\n\
            ShowRouletteMenuParams TheTopsCasinoData 1 200 0\nShowSlotMachineMenuParams GomorrahCasinoData 1 60 0\n\
            if GetCasinoWinningsLevel GomorrahCasinoData == 1\nset s to 1\nendif\nAddCardToPlayer\nShowLoveTesterMenuParams 40\nEnd\n";
        let psc = lower_with_corpus_map("ObjectReference", &symbols, source);
        for expected in [
            "B21_LotW_Minigames.ShowCaravanMenu(Self, CaravanDeckNash as FormList, 1, 0.25",
            "B21_LotW_Minigames.ShowBlackjackMenu(TheTopsCasinoData as FormList, 1, 200, 0)",
            "B21_LotW_Minigames.ShowRouletteMenu(TheTopsCasinoData as FormList, 1, 200, 0)",
            "B21_LotW_Minigames.ShowSlotMachineMenu(GomorrahCasinoData as FormList, 1, 60, 0)",
            "B21_LotW_Minigames.GetCasinoWinningsLevel(GomorrahCasinoData as FormList) == 1",
            "B21_LotW_Minigames.AddCardToPlayer(Self.GetBaseObject())",
            "Game.ShowSPECIALMenu()",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert_compiles_against_legends(&psc);
    }

    #[test]
    fn vanilla_geck_calls_lower_and_compile() {
        let symbols = [
            ("NoteA", "Holotape"), ("Mus", "MusicType"), ("Reg", "Form"), ("Zone", "EncounterZone"),
            ("Fade", "ImageSpaceModifier"), ("Imgs", "Form"), ("CellA", "Cell"), ("Msg", "Message"),
            ("LvlA", "LeveledItem"), ("Item", "MiscObject"), ("Glob", "GlobalVariable"), ("Flst", "FormList"),
            ("Storm", "Weather"), ("FacA", "Faction"), ("FacB", "Faction"), ("Npc", "Actor"), ("Spot", "ObjectReference"),
            ("Q", "Quest"), ("Pkg", "Package"), ("Mgef", "MagicEffect"), ("RaceA", "Race"), ("Greet", "Topic"),
            ("Couch", "Furniture"), ("Recipes", "Keyword"),
        ];
        let source = "ScriptName T\nshort s\nfloat f\nref r\nBegin GameMode\n\
            AddNote NoteA\nset s to GetHasNote NoteA\nRemoveNote NoteA\nForceActiveQuest Q\nResetQuest Q\nPlayMusic Mus\n\
            PlayBink \"VB01.bik\" 0 1 0\nPlayBink \"TheFrontier\\TFChapter1.bik\" 1 1 0 0\nset s to Npc.GetLevel\nset s to GetUnconscious\nset s to Npc.HasMagicEffect Mgef\n\
            DropMe\nset s to HasLoaded3D\nOpenTeammateContainer 1\nSetRumble 1 1 0.1\nset s to Npc.IsTalking\n\
            set s to GetInCellParam CellA Npc\nset s to Npc.IsWeaponOut\nAddItemToLeveledList LvlA Item 1 1 100\n\
            SetActorRefEssential 1\nset s to IsActorRefEssential\nset s to IsEssential\nset s to MenuMode\n\
            RemoveFromAllFactions\nset s to GetPCMiscStat \"Times Addicted\"\nset s to IsPS3\nset s to IsXBox\n\
            set s to IsDLCInstalled \"Tribal Pack\"\nset s to GetPCIsRace RaceA\nset s to GetPCIsSex Male\n\
            set s to GetIsSex Female\nset s to GetIsAlerted\nSetCellPublicFlag CellA 0\nset f to Sqrt f\nDispelAllSpells\n\
            set f to GetGlobalValue Glob\nset s to Player.IsHardcore\nset s to IsWeaponInList Flst\nReleaseWeatherOverride\n\
            set s to GetLockLevel\nAttachAshPile 2\nset s to GetSleeping\nset s to IsActor\nset f to Player.GetWeaponHealthPerc\n\
            ModWeaponHealthPerc -100\nShowRepairMenu\nTriggerScreenSplatter 50 25 2.0 2.0\nTriggerScreenBlood 10\n\
            set s to GetPCEnemyOfFaction FacA\nset s to IsRaining\nStartCannibal Npc\nSendTrespassAlarm Npc\n\
            set s to Spot.GetIsLockBroken\nset s to GetPlayerControlsDisabled\nset f to GetScale\n\
            Spot.CreateDetectionEvent Npc 100\nNpc.Drop Item 1\nset s to GetIsGhost\nset s to GetXPForNextLevel\n\
            ResetInterior CellA\nShowTutorialMenu Msg\nClearDestruction\nset s to GetContainerInventoryCount\n\
            set s to IsPlayerGrabbedRef Spot\nShowAllMapMarkers 1 0 0\nset s to GetAlarmed\nset s to GetIgnoreFriendlyHits\n\
            set s to IsChild\nSetCriticalStage GooStart\nShowRaceMenu\nShowBarberMenu\nForceTerminalBack\n\
            set s to GetIsCurrentWeather Storm\nset s to GetActorFactionPlayerEnemy\n\
            set s to IsPlayerInRegion Reg\nset s to Spot.GetMapMarkerVisible\nset s to GetCurrentAIProcedure\n\
            set s to Npc.GetCurrentAIPackage\nset s to IsOwner FacA\nset s to GetDayOfWeek\nset s to GetInZone Zone\n\
            set s to IsIdlePlaying\nset s to Npc.IsInCriticalStage DisintegrateEnd\nset s to IsGoreDisabled\n\
            set s to Npc.GetIsCreatureType 6\nset s to GetRestrained\nset s to Npc.GetShouldAttack Player\n\
            set s to HasBeenEaten\nset s to IsPlayerMovingIntoNewSpace\nset s to GetKnockedState\nset s to IsPC1stPerson\n\
            set s to GetKillingBlowLimb\nset s to IsPCSleeping\nset s to IsPlayerActionActive 9\nset s to GetFriendHit\n\
            set s to GetVATSMode\nset s to GetCauseOfDeath\nset s to GetHitLocation\nset s to GetIsCreature\n\
            set s to GetLastPlayerAction\nset s to Player.IsCurrentFurnitureObj Couch\nset s to Player.GetWeaponAnimType\n\
            Npc.SetActorFullName Msg\nSpot.ClearOwnership\nSpot.ResetInventory\nSetCellImageSpace CellA Imgs\n\
            SetVATSTarget 1\nPlayer.SexChange Male 1\nForceFlee\nReset3DState\nSetPackDuration 90.0\nSetItemValue 10\n\
            MatchRace Npc\nMatchFaceGeometry Npc\nSetCellFullName CellA Msg\nSetGlobalTimeMultiplier 0.5 1\n\
            TriggerHitShader 4\nPlayer.SetLevel 6\nSpot.Rotate Z -300\nSetAllVisible 1\nSetAllReachable 1\n\
            SetLastExtDoorActivated Spot\nSetPCSleepHours 3\nFadeSFX 4.0\nSetFactionReaction FacA FacB 100\n\
            SetZoneRespawns Zone 0\nSpot.SetMinimalUse 1\nSetNoAvoidance 1\nWakeUpPC\nClearActorsFactionsPlayerEnemyFlag\n\
            PickIdle\nSetSceneIsComplex 1\nStartMisterSandman Player\nStopWaiting Pkg\nWait Pkg\nSpot.EnterTrigger Player\n\
            AddTopic Greet\nSendAssaultAlarm Player FacA\nSetCellOwnership CellA FacA\nSetCellOwnership CellA\n\
            IncrementScriptedChallenge NVDLC01ChallengeDeadMansHand\nUnlockChallenge NVChallengeMojaveMaster\n\
            set s to GetChallengeCompleted NVChallengeKaboom\nRemoveRecurringFromChallenge NVChallengeBug\n\
            set s to IsImageSpaceActive Fade\nset s to GetAnimAction\nset s to GetForceSneak\nset r to GetParentRef\n\
            SetInCharGen 1\nset s to GetInCharGen\nset s to IsPlayerTagSkill Lockpick\nSetPlayerTagSkill Guns 0\n\
            set f to GetGameSetting iLockLevelMaxVeryEasy\nset f to Sin f 1\nset f to Tan f\nPipboyRadio Tune Spot\n\
            PipboyRadio 1\nset s to Spot.GetBroadcastState\nset s to GetIgnoreCrime\nShowSPECIALBookMenuParams 40\n\
            Npc.SetMerchantContainer Spot\nShowSleepWaitMenu 1 1\nplayer.ShowRecipeMenu Recipes\nSwapTexture Spot \"##Screen:0\" \"interface\\endgame\\endscrn_PF05\"\nEnd\n";
        let psc = lower_with_corpus_map("Actor", &symbols, source);
        for expected in [
            "Game.GetPlayer().AddItem(NoteA, 1, true)",
            "(Game.GetPlayer().GetItemCount(NoteA) > 0)",
            "Fusion:Geck.PlayMusic(Mus as MusicType)",
            "Game.PlayBink(\"B21Legacy/VB01.bk2\", (0 != 0))",
            &format!("Game.PlayBink(\"{}\", (1 != 0))", conv_core::legacy_assets::legacy_video_relative("TheFrontier\\TFChapter1.bik").unwrap()),
            "(Npc as Actor).GetLevel()",
            "Game.QueryStat(\"Times Addicted\")",
            "(Game.GetPlayer().GetLeveledActorBase().GetSex() == 0)",
            "((Self as Actor).GetLeveledActorBase().GetSex() == 1)",
            "(Self as Actor).SetCriticalStage(1)",
            "Fusion:Geck.IsInCriticalStage(Npc, 4)",
            "Fusion:Geck.GetIsCreatureType(Npc, 6 as Int)",
            "Fusion:Geck.SetActorFullName(Npc, Msg)",
            "Fusion:Geck.SexChange(Game.GetPlayer(), \"Male\", 1)",
            "Fusion:Geck.Rotate(Spot, \"Z\", -300",
            "Fusion:Geck.IncrementScriptedChallenge(\"NVDLC01ChallengeDeadMansHand\")",
            "Fusion:Geck.GetChallengeCompleted(\"NVChallengeKaboom\")",
            "Fusion:Geck.GetGameSetting(\"iLockLevelMaxVeryEasy\")",
            "B21_LotW_Script.PipboyRadio(\"Tune\", Spot)",
            "B21_LotW_Script.PipboyRadio(\"1\", None)",
            "Fusion:Geck.IsPlayerTagSkill(B21_LotW_Skills.Lockpick())",
            "B21_LotW_Script.GetBroadcastState(Spot)",
            "B21_LotW_Script.ShowRecipeMenu(Recipes as Keyword)",
            "Fusion:Geck.ShowRepairMenu(Self as Actor)",
            "Fusion:Geck.SetMerchantContainer(Npc as Actor, Spot)",
            "Fusion:Geck.ShowSleepWaitMenu()",
            "Fusion:Geck.SwapTextureOnRef(Spot, \"##Screen:0\"",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert_compiles_against_legends(&psc);

        let effect = lower_with_corpus_map("ActiveMagicEffect", &[], "ScriptName T\nfloat f\nBegin ScriptEffectUpdate\nset f to ScriptEffectElapsedSeconds / 10\nEnd\n");
        assert!(effect.contains("Fusion:Geck.ScriptEffectElapsedSeconds(Self.GetTargetActor(), Self.GetBaseObject())"), "{effect}");
        assert_compiles_against_legends(&effect);
    }

    #[test]
    fn non_vanilla_geck_calls_lower_and_compile() {
        let symbols = [
            ("LvlA", "LeveledActor"), ("Npc", "Actor"), ("FacA", "Faction"), ("FacB", "Faction"), ("Spot", "ObjectReference"),
            ("ClassA", "Class"), ("RaceA", "Race"), ("Mgef", "MagicEffect"), ("Q", "Quest"), ("Imgs", "ImageSpaceModifier"),
            ("Reg", "Form"),
        ];
        let source = "ScriptName T\nshort s\nfloat f\nref r\nBegin GameMode\n\
            AddNPCToLeveledList LvlA Npc 3\nset s to GetIsRace RaceA\nset s to GetFactionRank FacA\nModFactionRank FacA 1\n\
            set s to GetPCInFaction FacA\nset r to GetPlayerGrabbedRef\nset s to IsActorsAIOff\nModScale 0.5\n\
            set s to Npc.GetDetectionLevel Player\nset s to IsSwimming\nset f to GetTimeDead\nset s to Exists Spot\n\
            set s to SameRace Npc\nset s to GetIsClass ClassA\nset s to GetPCIsClass ClassA\nset s to PlayerInRegion Reg\n\
            set f to GetStartingPos Z\nset s to GetIsObjectType 40\nset s to IsCellOwner Spot FacA\n\
            AdvancePCLevel\nEssentialDeathReload \"Dead\"\nModFactionReaction FacA FacB 10\nPlayMagicEffectVisuals Mgef 2.0\n\
            SetPCExpelled FacA 1\nSetCameraFOV 90\nShowQuestStages Q\nSetImageSpace Imgs\nKillAllActors\n\
            set f to Cos f 1\nset f to Log f\nset s to GetForceRun\nset s to ChallengeLocked NVChallengeKaboom\n\
            RemoveMerchantContainer\nset r to PlaceAtMeHealthPercent Npc 50 2\nShowChargenMenu\nShowSPECIALBookMenu\n\
            set s to GetConcussed\nset s to IsLoadingMenuEnabled\nShowViewerStrings\nEnd\n";
        let psc = lower_with_corpus_map("Actor", &symbols, source);
        for expected in [
            "(LvlA as LeveledActor).AddForm(Npc, 3)",
            "((Self as Actor).GetRace() == RaceA as Race)",
            "Fusion:Geck.IsSwimming(Self)",
            "Fusion:Geck.GetPCIsClass(ClassA)",
            "Fusion:Geck.GetStartingPos(Self, \"Z\")",
            "Fusion:Geck.EssentialDeathReload(\"Dead\")",
            "Fusion:Geck.ModFactionReaction(FacA, FacB",
            "Fusion:Geck.SetCameraFOV(90",
            "Fusion:Geck.Cos(f, 1 != 0)",
            "Fusion:Geck.RemoveMerchantContainer(Self as Actor)",
            "Game.ShowSPECIALMenu()",
            "ShowViewerStrings dropped",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert_compiles_against_legends(&psc);
    }

    #[test]
    fn shared_maps_match_the_merged_yaml_for_every_exact_slice() {
        let corpus = complete_function_map_yaml(Some(&corpus_adapters(LEGENDS_SCRIPT_NATIVES_ENABLED)));
        let strict = complete_function_map_yaml(None);
        for (name, local) in [
            ("NVTechatticupRenoldsDialogueScript", RENOLDS_TRIGGER_SCPT_LOCAL),
            ("TecMineHostage", HOSTAGE_ACTOR_SCPT_LOCAL),
            ("VTechatticup", VTECHATTICUP_QUST_LOCAL),
            ("FreeformPowerArmor", POWER_ARMOR_QUST_LOCAL),
            ("INFO", RENOLDS_ACCEPT_INFO_LOCAL),
            ("INFO", RENOLDS_COMPLETE_INFO_LOCAL),
        ] {
            let key = format!("{local:06X}:FalloutNV.esm");
            let adapters = exact_slice_adapters(name, &key, "B21").unwrap();
            for (base, map) in [
                (&strict, load_native_function_map_for_scpt_record(name, &key, "B21").unwrap()),
                (&corpus, load_native_function_map_for_corpus_record(name, &key, "B21").unwrap()),
            ] {
                let yaml = override_entries(base.clone(), adapters);
                let expected = native_entries(&yaml).unwrap();
                assert_eq!(map.len(), expected.len());
                for key in yaml.lines().filter(|line| !line.starts_with(char::is_whitespace) && !line.starts_with('#'))
                    .filter_map(|line| line.trim_end().strip_suffix(':'))
                {
                    assert_eq!(map.get(key), expected.get(key), "{name}: {key}");
                }
            }
        }
    }

    #[test]
    fn activate_runs_the_target_onactivate_only_when_the_geck_flag_asks() {
        use fnv_script_native::function_map::EntryShape;

        // GECK `Activate Ref` leaves RunOnActivateBlockFlag at 0, but FO4's abDefaultProcessingOnly defaults to false, so a
        // container whose OnActivate runs `Activate player` would reopen after every close.
        let map = load_native_function_map_for_corpus_record("Any", "000800:FalloutNV.esm", "B21").expect("corpus map");
        let template = |arity: usize| match map.get_for_arity("Activate", arity).map(|entry| &entry.shape) {
            Some(EntryShape::Papyrus { template }) => template.clone(),
            other => panic!("Activate/{arity}: {other:?}"),
        };
        assert_eq!(template(1), "{self}.Activate({arg0}, true)");
        assert_eq!(template(2), "{self}.Activate({arg0}, {arg1} == 0)");
    }

    #[test]
    fn exact_slice_maps_only_the_audited_record_identities() {
        use fnv_script_native::function_map::EntryShape;

        let trigger = load_native_function_map_for_exact_slice_record(
            "NVTechatticupRenoldsDialogueScript",
            "134491:FalloutNV.esm",
            "FNV_FO3",
        )
        .unwrap();
        assert!(matches!(
            trigger.get("AddScriptPackage").map(|entry| &entry.shape),
            Some(EntryShape::Expansion { template })
                if template.contains("TechaticupNCRRenoldsDialoguePackageData.ApplyToRef({self})")
                    && template.contains("{self}.EvaluatePackage(true)")
        ));

        let hostage = load_native_function_map_for_exact_slice_record(
            "TecMineHostage",
            "123191:FalloutNV.esm",
            "FNV_FO3",
        )
        .unwrap();
        assert!(matches!(
            hostage.get("Activate").map(|entry| &entry.shape),
            Some(EntryShape::Papyrus { template })
                if template == "Self.Activate(akActionRef, true)"
        ));
        assert!(matches!(
            hostage
                .get("saytecminehostagefreedgreeting")
                .map(|entry| &entry.shape),
            Some(EntryShape::Papyrus { template })
                if template.contains("{self}.SayCustom(TecMineHostageFreedGreeting")
        ));

        let wrong_id = load_native_function_map_for_exact_slice_record(
            "NVTechatticupRenoldsDialogueScript",
            "134492:FalloutNV.esm",
            "FNV_FO3",
        )
        .unwrap();
        assert!(matches!(
            wrong_id.get("AddScriptPackage").map(|entry| &entry.shape),
            Some(EntryShape::Drop {
                strict_failure: true,
                ..
            })
        ));

        let power_armor = FnvScriptContext::load_for_exact_slice_record(
            "FreeformPowerArmor",
            "06136D:FalloutNV.esm",
            "FNV_FO3",
        )
        .unwrap();
        assert_eq!(
            power_armor.function_map["addperk"].papyrus.as_deref(),
            Some("Game.GetPlayer().AddPerk({arg0}, true)")
        );
        assert_eq!(
            power_armor.function_map["setpccanusepowerarmor"]
                .papyrus
                .as_deref(),
            Some("FNVSliceCompat.SetPCCanUsePowerArmor({arg0} != 0)")
        );

        let vtechatticup = FnvScriptContext::load_for_exact_slice_record(
            "VTechatticup",
            "11F935:FalloutNV.esm",
            "FNV_FO3",
        )
        .unwrap();
        assert_eq!(
            vtechatticup.function_map["completequest"]
                .papyrus
                .as_deref(),
            Some("{arg0}.CompleteQuest()")
        );
        assert_eq!(
            vtechatticup.function_map["addreputation"].papyrus.as_deref(),
            Some("FusionFramework:FameInfamy.Add({arg0}, {arg1} as Int, {arg2} as Int)")
        );
        assert!(!vtechatticup.function_map.contains_key("modrepnvncr"));
        let vtechatticup_wrong_plugin = FnvScriptContext::load_for_exact_slice_record(
            "VTechatticup",
            "11F935:FNV_FO3_Merged.esm",
            "FNV_FO3",
        )
        .unwrap();
        assert_eq!(
            vtechatticup_wrong_plugin.function_map["completequest"]
                .papyrus
                .as_deref(),
            Some("{arg0}.CompleteAllObjectives()")
        );

        let wrong_plugin = FnvScriptContext::load_for_exact_slice_record(
            "FreeformPowerArmor",
            "06136D:Other.esm",
            "FNV_FO3",
        )
        .unwrap();
        assert_eq!(
            wrong_plugin.function_map["setpccanusepowerarmor"]
                .rewrite
                .as_deref(),
            Some("drop_with_warning")
        );
    }
    #[test]
    fn nova_terminal_and_barter_ui_lower_and_compile() {
        let mut ctx = nvse_context("Quest", "B21_T_Bbs");
        ctx.target.insert_udf("AZKeyUDF", "B21_T_Key");
        let source = "scn AZBBSQuestScript\nint bShow\nint iCount\nstring_var sFile\n\
            Begin MenuMode 1057\n\
            if eval (bShow)\n\
              SetOnKeyDownEventHandler AZKeyUDF 1 264\n\
              SetUIFloatAlt \"ComputersMenu/AZBBSThreadWindow/visible\" 1\n\
              array_var aJson = &(ReadFromJSON $sFile \"\" 0 0)\n\
              array_var aOp = (*aJson)[\"op\"]\n\
              SetUIStringAlt \"ComputersMenu/AZBBSThreadWindow/_title\" aOp[\"title\"]\n\
              int iIndex = 0\n\
              while (iIndex < iCount)\n\
                AddTileFromTemplate \"ComputersMenu/AZBBSThreadWindow|bbsPostTemplate|BBSPost%g\" iIndex\n\
                iIndex += 1\n\
              loop\n\
              SetUIFloatAlt \"ComputersMenu/AZBBSThreadWindow/_h\" (GetUIFloatAlt \"ComputersMenu/AZBBSThreadWindow/BBSPost0/y\")\n\
              UnloadUIComponent \"ComputersMenu/AZBBSThreadWindow/bbsPost0\"\n\
              ClickMenuTile \"ComputersMenu/AZBBSThreadWindow/Scrollbar/scrollbar_vert_page_up\"\n\
              return\n\
            endif\n\
            End\n";
        let psc = lower_nvse(&ctx, source);
        for expected in [
            "Fusion:JIP.SetOnKeyDownEventHandler(\"B21_T_Key\", 1, 264)",
            "Fusion:NVSE.SetUIFloatAlt(\"ComputersMenu/AZBBSThreadWindow/visible\", 1)",
            "Fusion:NVSE.ar_Box(Fusion:NVSE.ReadFromJSON(sFile, \"\", 0, 0))",
            "Fusion:NVSE.ar_GetArrayAt(Fusion:NVSE.ar_GetArrayAt(aJson, \"value\"), \"op\")",
            "Fusion:NVSE.SetUIString(\"ComputersMenu/AZBBSThreadWindow/_title\"",
            "iIndex = 0",
            "Fusion:JIP.AddTileFromTemplate(Fusion:NVSE.sv_Construct(\"ComputersMenu/AZBBSThreadWindow|bbsPostTemplate|BBSPost%g\", iIndex))",
            "Fusion:NVSE.GetUIFloat(\"ComputersMenu/AZBBSThreadWindow/BBSPost0/y\")",
            "Fusion:JIP.UnloadUIComponent(\"ComputersMenu/AZBBSThreadWindow/bbsPost0\")",
            "Fusion:JIP.ClickMenuTile(\"ComputersMenu/AZBBSThreadWindow/Scrollbar/scrollbar_vert_page_up\")",
            // The block runs on open, then every frame until the terminal closes; its `return` ends one run only.
            "Function B21MenuMode0()",
            "If (abOpening && !B21MenuModeLoop0)",
            "While B21MenuOpen_TerminalMenu",
            "Utility.WaitMenuMode(0.0333)",
        ] {
            assert!(psc.contains(expected), "{expected} missing from:\n{psc}");
        }
        assert!(!psc.contains("B21 unconverted"), "{psc}");
        assert_compiles_against_legends(&psc);

        let mut udf_ctx = nvse_context("ObjectReference", "B21_T_BarterOpen");
        udf_ctx.target.insert_udf("AZCloseUDF", "B21_T_BarterClose");
        let udf = lower_nvse(
            &udf_ctx,
            "scn AZLegionVendorBarterMenuOpenUDF\nint iMenuID\nref rVendor\nBegin Function {iMenuID}\n\
             rVendor = GetMenuTargetRef 1053\nSetOnMenuCloseEventHandler AZCloseUDF 1 1053\n\
             SetUIStringAlt \"BarterMenu\\NOGLOW_BRANCH\\BM_CapsFlow\\BM_CapsLabel\\string\" \"Denarii\"\n\
             con_SetGameSetting \"sInventoryCaps\" \"Denarii\"\nRefreshItemsList\nEnd\n",
        );
        for expected in [
            "Fusion:JIP.GetMenuTargetRef(1053)",
            "Fusion:JIP.SetOnMenuCloseEventHandler(\"B21_T_BarterClose\", 1, 1053)",
            "Fusion:NVSE.con_SetGameSetting(\"sInventoryCaps\", \"Denarii\")",
            "Fusion:JIP.RefreshItemsList()",
        ] {
            assert!(udf.contains(expected), "{expected} missing from:\n{udf}");
        }
        assert!(!udf.contains("B21 unconverted"), "{udf}");
        assert_compiles_against_legends(&udf);
    }
}
