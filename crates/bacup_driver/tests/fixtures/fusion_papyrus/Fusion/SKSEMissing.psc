Scriptname Fusion:SKSEMissing Native Hidden
{SKSE64 Papyrus functions that are not implemented yet or do not apply to Fallout 4: declared so scripts compile,
they do nothing and return a neutral value (False, 0, None). Apart from Fusion:SKSE because Fallout 4 loads no
script with more than 511 global functions.}

; ---------------------------------------------------------------------------------------------------------
; ActiveMagicEffect
; ---------------------------------------------------------------------------------------------------------

Float Function GetDuration(ActiveMagicEffect akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMagnitude(ActiveMagicEffect akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetTimeElapsed(ActiveMagicEffect akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Function RegisterForActorAction(ScriptObject akSelf, Int actionType) Global
{Not implemented. Does nothing. (ActiveMagicEffect, Alias, Form)}
EndFunction

Function RegisterForCrosshairRef(ScriptObject akSelf) Global
{Not implemented. Does nothing. (ActiveMagicEffect, Alias, Form)}
EndFunction

Function RegisterForNiNodeUpdate(ScriptObject akSelf) Global
{Fallout 4 sends no event after a 3D (NiNode) rebuild. (ActiveMagicEffect, Alias, Form)}
EndFunction

Function UnregisterForActorAction(ScriptObject akSelf, Int actionType) Global
{Not implemented. Does nothing. (ActiveMagicEffect, Alias, Form)}
EndFunction

Function UnregisterForAllControls(ScriptObject akSelf) Global
{Not implemented. Does nothing. (ActiveMagicEffect, Alias, Form)}
EndFunction

Function UnregisterForCrosshairRef(ScriptObject akSelf) Global
{Not implemented. Does nothing. (ActiveMagicEffect, Alias, Form)}
EndFunction

Function UnregisterForNiNodeUpdate(ScriptObject akSelf) Global
{See RegisterForNiNodeUpdate. (ActiveMagicEffect, Alias, Form)}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Actor
; ---------------------------------------------------------------------------------------------------------

Function EquipItemById(Actor akSelf, Form item, Int itemId, Int equipSlot = 0, Bool preventUnequip = false, Bool equipSound = true) Global
{Not implemented. Does nothing.}
EndFunction

Int Function GetEquippedItemId(Actor akSelf, Int aLocation) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Form Function GetEquippedObject(Actor akSelf, Int aLocation) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Faction[] Function GetFactions(Actor akSelf, Int minRank, Int maxRank) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Spell Function GetNthSpell(Form akSelf, Int n) Global
{Not implemented. Returns None. (Actor, ActorBase, Race, Shout)}
    Return None
EndFunction

Int Function GetSpellCount(Form akSelf) Global
{Not implemented. Returns 0. (Actor, ActorBase, Race)}
    Return 0
EndFunction

Int Function GetWornItemId(Actor akSelf, Int slotMask) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Function RegenerateHead(Actor akSelf) Global
{Skyrim's body weight slider and head regeneration; Fallout 4 builds bodies and faces through its own morphs.}
EndFunction

Function ReplaceHeadPart(Actor akSelf, HeadPart oPart, HeadPart newPart) Global
{Not implemented. Does nothing.}
EndFunction

Function ResetAI(Actor akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function ResetExpressionOverrides(Actor akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function SetExpressionModifier(Actor akSelf, Int index, Float value) Global
{Not implemented. Does nothing.}
EndFunction

Function SetExpressionPhoneme(Actor akSelf, Int index, Float value) Global
{Not implemented. Does nothing.}
EndFunction

Function UpdateWeight(Actor akSelf, Float neckDelta) Global
{Skyrim's body weight slider and head regeneration; Fallout 4 builds bodies and faces through its own morphs.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; ActorBase
; ---------------------------------------------------------------------------------------------------------

CombatStyle Function GetCombatStyle(ActorBase akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Float Function GetFaceMorph(ActorBase akSelf, Int index) Global
{Skyrim's face sliders; Fallout 4 faces are morph-region based.}
    Return 0.0
EndFunction

Int Function GetFacePreset(ActorBase akSelf, Int index) Global
{Skyrim's face sliders; Fallout 4 faces are morph-region based.}
    Return 0
EndFunction

TextureSet Function GetFaceTextureSet(ActorBase akSelf) Global
{Skyrim's face sliders; Fallout 4 faces are morph-region based.}
    Return None
EndFunction

Form Function GetHairColor(ActorBase akSelf) Global
{Skyrim's face sliders; Fallout 4 faces are morph-region based.}
    Return None
EndFunction

Float Function GetHeight(ActorBase akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Int Function GetIndexOfHeadPartByType(ActorBase akSelf, Int type) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Int Function GetIndexOfOverlayHeadPartByType(ActorBase akSelf, Int type) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

HeadPart Function GetNthHeadPart(ActorBase akSelf, Int slotPart) Global
{Not implemented. Returns None.}
    Return None
EndFunction

HeadPart Function GetNthOverlayHeadPart(ActorBase akSelf, Int slotPart) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNumHeadParts(ActorBase akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Int Function GetNumOverlayHeadParts(ActorBase akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Armor Function GetSkin(Form akSelf) Global
{Not implemented. Returns None. (ActorBase, Race)}
    Return None
EndFunction

Armor Function GetSkinFar(ActorBase akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

VoiceType Function GetVoiceType(ActorBase akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Function SetClass(ActorBase akSelf, Class c) Global
{Not implemented. Does nothing.}
EndFunction

Function SetCombatStyle(ActorBase akSelf, CombatStyle cs) Global
{Not implemented. Does nothing.}
EndFunction

Function SetFaceMorph(ActorBase akSelf, Float value, Int index) Global
{Skyrim's face sliders; Fallout 4 faces are morph-region based.}
EndFunction

Function SetFacePreset(ActorBase akSelf, Int value, Int index) Global
{Skyrim's face sliders; Fallout 4 faces are morph-region based.}
EndFunction

Function SetFaceTextureSet(ActorBase akSelf, TextureSet textures) Global
{Skyrim's face sliders; Fallout 4 faces are morph-region based.}
EndFunction

Function SetHairColor(ActorBase akSelf, Form color) Global
{Skyrim's face sliders; Fallout 4 faces are morph-region based.}
EndFunction

Function SetHeight(ActorBase akSelf, Float height) Global
{Not implemented. Does nothing.}
EndFunction

Function SetNthHeadPart(ActorBase akSelf, HeadPart aHeadPart, Int slotPart) Global
{Not implemented. Does nothing.}
EndFunction

Function SetSkin(Form akSelf, Armor skin) Global
{Not implemented. Does nothing. (ActorBase, Race)}
EndFunction

Function SetSkinFar(ActorBase akSelf, Armor skin) Global
{Not implemented. Does nothing.}
EndFunction

Function SetVoiceType(ActorBase akSelf, VoiceType nVoice) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; ActorValueInfo
; ---------------------------------------------------------------------------------------------------------

Float Function ActorValueInfo_GetExperienceForLevel(ActorValue akSelf, Int currentLevel) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
    Return 0.0
EndFunction

Int Function ActorValueInfo_GetSkillLegendaryLevel(ActorValue akSelf) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
    Return 0
EndFunction

Function ActorValueInfo_SetSkillLegendaryLevel(ActorValue akSelf, Int level) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
EndFunction

Function AddSkillExperience(ActorValue akSelf, Float exp) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
EndFunction

ActorValue Function GetActorValueInfoByID(Int id) Global
{Not implemented. Returns None.}
    Return None
EndFunction

ActorValue Function GetAVIByID(Int id) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Perk[] Function GetPerks(ActorValue akSelf, Actor akActor = None, Bool unowned = true, Bool allRanks = false) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
    Return None
EndFunction

Function GetPerkTree(ActorValue akSelf, FormList list, Actor akActor = None, Bool unowned = true, Bool allRanks = false) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
EndFunction

Float Function GetSkillExperience(ActorValue akSelf) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
    Return 0.0
EndFunction

Float Function GetSkillImproveMult(ActorValue akSelf) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
    Return 0.0
EndFunction

Float Function GetSkillImproveOffset(ActorValue akSelf) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
    Return 0.0
EndFunction

Float Function GetSkillOffsetMult(ActorValue akSelf) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
    Return 0.0
EndFunction

Float Function GetSkillUseMult(ActorValue akSelf) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
    Return 0.0
EndFunction

Bool Function IsSkill(ActorValue akSelf) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
    Return False
EndFunction

Function SetSkillExperience(ActorValue akSelf, Float exp) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
EndFunction

Function SetSkillImproveMult(ActorValue akSelf, Float value) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
EndFunction

Function SetSkillImproveOffset(ActorValue akSelf, Float value) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
EndFunction

Function SetSkillOffsetMult(ActorValue akSelf, Float value) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
EndFunction

Function SetSkillUseMult(ActorValue akSelf, Float value) Global
{Skyrim's skill progression (experience, legendary levels, skill perk trees); Fallout 4 has no skills.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Ammo
; ---------------------------------------------------------------------------------------------------------

Float Function GetDamage(Ammo akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Projectile Function GetProjectile(Form akSelf) Global
{Not implemented. Returns None. (Ammo, MagicEffect)}
    Return None
EndFunction

Bool Function IsBolt(Ammo akSelf) Global
{Fallout 4 has no crossbow bolts.}
    Return False
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Apparatus
; ---------------------------------------------------------------------------------------------------------

Int Function GetQuality(Form akSelf) Global
{Fallout 4 has no alchemy apparatus forms.}
    Return 0
EndFunction

Function SetQuality(Form akSelf, Int quality) Global
{Fallout 4 has no alchemy apparatus forms.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Armor
; ---------------------------------------------------------------------------------------------------------

String Function GetIconPath(Armor akSelf, Bool bFemalePath) Global
{Not implemented. Returns "".}
    Return ""
EndFunction

String Function GetMessageIconPath(Armor akSelf, Bool bFemalePath) Global
{Not implemented. Returns "".}
    Return ""
EndFunction

String Function GetModelPath(Form akSelf, Bool firstPerson = False, Bool female = False) Global
{Not implemented. Returns "". (Armor, ArmorAddon, Art, Weapon)}
    Return ""
EndFunction

Form Function GetNthArmorAddon(Armor akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNumArmorAddons(Armor akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Int Function GetWeightClass(Armor akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Bool Function IsBoots(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsClothing(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsClothingBody(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsClothingFeet(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsClothingHands(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsClothingHead(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsClothingPoor(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsClothingRich(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsClothingRing(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsCuirass(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsGauntlets(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsHeavyArmor(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsHelmet(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsJewelry(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsLightArmor(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsShield(Armor akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function SetIconPath(Armor akSelf, String path, Bool bFemalePath) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMessageIconPath(Armor akSelf, String path, Bool bFemalePath) Global
{Not implemented. Does nothing.}
EndFunction

Function SetModelPath(Form akSelf, String path, Bool firstPerson = False, Bool female = False) Global
{Not implemented. Does nothing. (Armor, ArmorAddon, Art, Weapon)}
EndFunction

Function SetWeightClass(Armor akSelf, Int weightClass) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; ArmorAddon
; ---------------------------------------------------------------------------------------------------------

TextureSet Function GetModelNthTextureSet(Form akSelf, Int n, Bool first, Bool female) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetModelNumTextureSets(Form akSelf, Bool first, Bool female) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Race Function GetNthAdditionalRace(Form akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNumAdditionalRaces(Form akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Function SetModelNthTextureSet(Form akSelf, TextureSet texture, Int n, Bool first, Bool female) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Book
; ---------------------------------------------------------------------------------------------------------

Int Function Book_GetSkill(Book akSelf) Global
{Skyrim's skill books and spell tomes; Fallout 4 books teach neither.}
    Return 0
EndFunction

Spell Function GetSpell(Book akSelf) Global
{Skyrim's skill books and spell tomes; Fallout 4 books teach neither.}
    Return None
EndFunction

Bool Function IsRead(Book akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsTakeable(Book akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Camera
; ---------------------------------------------------------------------------------------------------------

Float Function GetFirstPersonFieldOfView() Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetFirstPersonFOV() Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetWorldFieldOfView() Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetWorldFOV() Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Function SetFirstPersonFieldOfView(Float fov) Global
{Not implemented. Does nothing.}
EndFunction

Function SetFirstPersonFOV(Float fov) Global
{Not implemented. Does nothing.}
EndFunction

Function SetWorldFieldOfView(Float fov) Global
{Not implemented. Does nothing.}
EndFunction

Function SetWorldFOV(Float fov) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Cell
; ---------------------------------------------------------------------------------------------------------

Float Function GetActualWaterLevel(Cell akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetWaterLevel(Cell akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

; ---------------------------------------------------------------------------------------------------------
; ColorForm
; ---------------------------------------------------------------------------------------------------------

Int Function ColorForm_GetBlue(Form akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Int Function ColorForm_GetGreen(Form akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Float Function ColorForm_GetHue(Form akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Int Function ColorForm_GetRed(Form akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Float Function ColorForm_GetSaturation(Form akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function ColorForm_GetValue(Form akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Int Function GetColor(Form akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Function SetColor(Form akSelf, Int color) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; CombatStyle
; ---------------------------------------------------------------------------------------------------------

Bool Function GetAllowDualWielding(CombatStyle akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Float Function GetAvoidThreatChance(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetCloseRangeDuelingCircleMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetCloseRangeDuelingFallbackMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetCloseRangeFlankingFlankDistance(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetCloseRangeFlankingStalkTime(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetDefensiveMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetFlightDiveBombChance(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetFlightFlyingAttackChance(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetFlightHoverChance(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetGroupOffensiveMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetLongRangeStrafeMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMagicMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMeleeAttackStaggeredMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMeleeBashAttackMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMeleeBashMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMeleeBashPowerAttackMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMeleeBashRecoiledMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMeleeMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMeleePowerAttackBlockingMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMeleePowerAttackStaggeredMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetMeleeSpecialAttackMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetOffensiveMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetRangedMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetShoutMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetStaffMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetUnarmedMult(CombatStyle akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Function SetAllowDualWielding(CombatStyle akSelf, Bool allow) Global
{Not implemented. Does nothing.}
EndFunction

Function SetAvoidThreatChance(CombatStyle akSelf, Float chance) Global
{Not implemented. Does nothing.}
EndFunction

Function SetCloseRangeDuelingCircleMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetCloseRangeDuelingFallbackMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetCloseRangeFlankingFlankDistance(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetCloseRangeFlankingStalkTime(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetDefensiveMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetFlightDiveBombChance(CombatStyle akSelf, Float chance) Global
{Not implemented. Does nothing.}
EndFunction

Function SetFlightFlyingAttackChance(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetFlightHoverChance(CombatStyle akSelf, Float chance) Global
{Not implemented. Does nothing.}
EndFunction

Function SetGroupOffensiveMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetLongRangeStrafeMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMagicMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMeleeAttackStaggeredMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMeleeBashAttackMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMeleeBashMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMeleeBashPowerAttackMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMeleeBashRecoiledMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMeleeMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMeleePowerAttackBlockingMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMeleePowerAttackStaggeredMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMeleeSpecialAttackMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetOffensiveMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetRangedMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetShoutMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetStaffMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

Function SetUnarmedMult(CombatStyle akSelf, Float mult) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; DefaultObjectManager
; ---------------------------------------------------------------------------------------------------------

Form Function GetForm(Form akSelf, String aKey) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Function SetForm(Form akSelf, String aKey, Form newForm) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Enchantment
; ---------------------------------------------------------------------------------------------------------

Enchantment Function GetBaseEnchantment(Enchantment akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

FormList Function GetKeywordRestrictions(Enchantment akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Function SetKeywordRestrictions(Enchantment akSelf, FormList newKeywordList) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; EquipSlot
; ---------------------------------------------------------------------------------------------------------

Form Function GetNthParent(Form akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNumParents(Form akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Faction
; ---------------------------------------------------------------------------------------------------------

Function ClearFactionFlag(Faction akSelf, Int flag) Global
{Not implemented. Does nothing.}
EndFunction

Function ClearVendor(Faction akSelf) Global
{Not implemented. Does nothing.}
EndFunction

FormList Function GetBuySellList(Faction akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

ObjectReference Function GetMerchantContainer(Faction akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetVendorEndHour(Faction akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Int Function GetVendorRadius(Faction akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Int Function GetVendorStartHour(Faction akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Bool Function IsFactionFlagSet(Faction akSelf, Int flag) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsNotSellBuy(Faction akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsVendor(Faction akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function MakeVendor(Faction akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Bool Function OnlyBuysStolenItems(Faction akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function SetBuySellList(Faction akSelf, FormList akList) Global
{Not implemented. Does nothing.}
EndFunction

Function SetFactionFlag(Faction akSelf, Int flag) Global
{Not implemented. Does nothing.}
EndFunction

Function SetMerchantContainer(Faction akSelf, ObjectReference akContainer) Global
{Not implemented. Does nothing.}
EndFunction

Function SetNotSellBuy(Faction akSelf, Bool notSellBuy) Global
{Not implemented. Does nothing.}
EndFunction

Function SetOnlyBuysStolenItems(Faction akSelf, Bool onlyStolen) Global
{Not implemented. Does nothing.}
EndFunction

Function SetVendorEndHour(Faction akSelf, Int hour) Global
{Not implemented. Does nothing.}
EndFunction

Function SetVendorRadius(Faction akSelf, Int radius) Global
{Not implemented. Does nothing.}
EndFunction

Function SetVendorStartHour(Faction akSelf, Int hour) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Flora
; ---------------------------------------------------------------------------------------------------------

Sound Function GetHarvestSound(Form akSelf) Global
{Not implemented. Returns None. (Flora, TreeObject)}
    Return None
EndFunction

Form Function GetIngredient(Form akSelf) Global
{Not implemented. Returns None. (Flora, TreeObject)}
    Return None
EndFunction

Function SetHarvestSound(Form akSelf, Sound akSoundDescriptor) Global
{Not implemented. Does nothing. (Flora, TreeObject)}
EndFunction

Function SetIngredient(Form akSelf, Form akIngredient) Global
{Not implemented. Does nothing. (Flora, TreeObject)}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Form
; ---------------------------------------------------------------------------------------------------------

TextureSet Function GetWorldModelNthTextureSet(Form akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetWorldModelNumTextureSets(Form akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Function SetPlayerKnows(Form akSelf, Bool knows) Global
{Not implemented. Does nothing.}
EndFunction

Function SetWorldModelNthTextureSet(Form akSelf, TextureSet nSet, Int n) Global
{Not implemented. Does nothing.}
EndFunction

Form Function TempClone(Form akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Game
; ---------------------------------------------------------------------------------------------------------

ObjectReference Function GetDialogueTarget() Global
{Not implemented. Returns None.}
    Return None
EndFunction

Float Function GetExperienceForLevel(Int currentLevel) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Form Function GetHotkeyBoundObject(Int hotkey) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNthTintMaskColor(Int n) Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
    Return 0
EndFunction

String Function GetNthTintMaskTexturePath(Int n) Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
    Return ""
EndFunction

Int Function GetNthTintMaskType(Int n) Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
    Return 0
EndFunction

Int Function GetNumTintMasks() Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
    Return 0
EndFunction

Int Function GetNumTintsByType(Int type) Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
    Return 0
EndFunction

Float Function GetPlayerExperience() Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Bool Function GetPlayerMovementMode() Global
{Not implemented. Returns False.}
    Return False
EndFunction

Int Function GetSkillLegendaryLevel(String aActorValue) Global
{Skyrim's legendary skill resets; Fallout 4 has no skill levels to reset.}
    Return 0
EndFunction

Int Function GetTintMaskColor(Int type, Int index) Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
    Return 0
EndFunction

String Function GetTintMaskTexturePath(Int type, Int index) Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
    Return ""
EndFunction

Bool Function IsObjectFavorited(Form aForm) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function LoadGame(String name) Global
{Not implemented. Does nothing.}
EndFunction

Function SaveGame(String name) Global
{Not implemented. Does nothing.}
EndFunction

Function SetNthTintMaskColor(Int n, Int color) Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
EndFunction

Function SetNthTintMaskTexturePath(String path, Int n) Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
EndFunction

Function SetPlayerExperience(Float exp) Global
{Not implemented. Does nothing.}
EndFunction

Function SetPlayerLevel(Int level) Global
{Not implemented. Does nothing.}
EndFunction

Function SetPlayersLastRiddenHorse(Actor horse) Global
{Fallout 4 has no horses.}
EndFunction

Function SetSkillLegendaryLevel(String aActorValue, Int level) Global
{Skyrim's legendary skill resets; Fallout 4 has no skill levels to reset.}
EndFunction

Function SetTintMaskColor(Int color, Int type, Int index) Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
EndFunction

Function SetTintMaskTexturePath(String path, Int type, Int index) Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
EndFunction

Function UnbindObjectHotkey(Int hotkey) Global
{Not implemented. Does nothing.}
EndFunction

Function UpdateHairColor() Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
EndFunction

Function UpdateTintMaskColors() Global
{Skyrim's tint-mask face layers; Fallout 4 faces use its own tinting (LooksMenu / F4SE face morphs).}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; GameData
; ---------------------------------------------------------------------------------------------------------

Form[] Function GetAllAmmo(String modName, Keyword[] keywords = None, Bool playable = true) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Form[] Function GetAllArmor(String modName, Keyword[] keywords = None, Bool playable = true, Bool ignoreTemplates = true, Bool ignoreEnchantments = true, Bool onlyEnchanted = false, Bool ignoreSkin = true) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Form[] Function GetAllBooks(String modName, Keyword[] keywords = None, Bool regular = true, Bool aSpell = false, Bool skill = false) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Form[] Function GetAllIngredients(String modName, Keyword[] keywords = None) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Form[] Function GetAllKeys(String modName, Keyword[] keywords = None) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Form[] Function GetAllMiscItems(String modName, Keyword[] keywords = None) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Form[] Function GetAllPotions(String modName, Keyword[] keywords = None, Bool potions = true, Bool food = false, Bool poison = false) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Form[] Function GetAllScrolls(String modName, Keyword[] keywords = None) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Form[] Function GetAllWeapons(String modName, Keyword[] keywords = None, Bool playable = true, Bool ignoreTemplates = true, Bool ignoreEnchantments = true, Bool onlyEnchanted = false, Int weaponTypes = -1) Global
{Not implemented. Returns None.}
    Return None
EndFunction

; ---------------------------------------------------------------------------------------------------------
; HeadPart
; ---------------------------------------------------------------------------------------------------------

Int Function GetIndexOfExtraPart(HeadPart akSelf, HeadPart p) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

HeadPart Function GetNthExtraPart(HeadPart akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNumExtraParts(HeadPart akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Ingredient
; ---------------------------------------------------------------------------------------------------------

Bool Function GetIsNthEffectKnown(Ingredient akSelf, Int index) Global
{Fallout 4 ingredients have no known-effect flags.}
    Return False
EndFunction

; ---------------------------------------------------------------------------------------------------------
; MagicEffect
; ---------------------------------------------------------------------------------------------------------

Function ClearEffectFlag(MagicEffect akSelf, Int flag) Global
{Not implemented. Does nothing.}
EndFunction

Int Function GetArea(MagicEffect akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Float Function GetBaseCost(MagicEffect akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Form Function GetCastingArt(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetCastingType(MagicEffect akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Float Function GetCastTime(Form akSelf) Global
{Not implemented. Returns 0.0. (MagicEffect, Scroll, Spell)}
    Return 0.0
EndFunction

Int Function GetDeliveryType(MagicEffect akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Form Function GetEnchantArt(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

EffectShader Function GetEnchantShader(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Spell Function GetEquipAbility(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Explosion Function GetExplosion(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Form Function GetHitEffectArt(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

EffectShader Function GetHitShader(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

ImageSpaceModifier Function GetImageSpaceMod(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

ImpactDataSet Function GetImpactDataSet(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Light Function GetLight(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Perk Function GetPerk(Form akSelf) Global
{Not implemented. Returns None. (MagicEffect, Scroll, Spell)}
    Return None
EndFunction

String Function GetResistance(MagicEffect akSelf) Global
{Not implemented. Returns "".}
    Return ""
EndFunction

Int Function GetSkillLevel(MagicEffect akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Float Function GetSkillUsageMult(MagicEffect akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Sound[] Function GetSounds(MagicEffect akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Bool Function IsEffectFlagSet(MagicEffect akSelf, Int flag) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function SetArea(MagicEffect akSelf, Int area) Global
{Not implemented. Does nothing.}
EndFunction

Function SetAssociatedSkill(MagicEffect akSelf, String skill) Global
{Not implemented. Does nothing.}
EndFunction

Function SetBaseCost(MagicEffect akSelf, Float cost) Global
{Not implemented. Does nothing.}
EndFunction

Function SetCastingArt(MagicEffect akSelf, Form obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetCastTime(MagicEffect akSelf, Float castTime) Global
{Not implemented. Does nothing.}
EndFunction

Function SetEffectFlag(MagicEffect akSelf, Int flag) Global
{Not implemented. Does nothing.}
EndFunction

Function SetEnchantArt(MagicEffect akSelf, Form obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetEnchantShader(MagicEffect akSelf, EffectShader obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetEquipAbility(MagicEffect akSelf, Spell obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetExplosion(MagicEffect akSelf, Explosion obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetHitEffectArt(MagicEffect akSelf, Form obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetHitShader(MagicEffect akSelf, EffectShader obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetImageSpaceMod(MagicEffect akSelf, ImageSpaceModifier obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetImpactDataSet(MagicEffect akSelf, ImpactDataSet obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetLight(MagicEffect akSelf, Light obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetPerk(MagicEffect akSelf, Perk obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetProjectile(MagicEffect akSelf, Projectile obj) Global
{Not implemented. Does nothing.}
EndFunction

Function SetResistance(MagicEffect akSelf, String skill) Global
{Not implemented. Does nothing.}
EndFunction

Function SetSkillLevel(MagicEffect akSelf, Int level) Global
{Not implemented. Does nothing.}
EndFunction

Function SetSkillUsageMult(MagicEffect akSelf, Float usageMult) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; NetImmerse
; ---------------------------------------------------------------------------------------------------------

Function SetNodeTextureSet(ObjectReference ref, String node, TextureSet tSet, Bool firstPerson) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; ObjectReference
; ---------------------------------------------------------------------------------------------------------

Function CreateEnchantment(ObjectReference akSelf, Float maxCharge, MagicEffect[] effects, Float[] magnitudes, Int[] areas, Int[] durations) Global
{Skyrim's enchantment charge and poisons; Fallout 4 weapons have no charge or poison.}
EndFunction

ObjectReference Function GetEnableParent(ObjectReference akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Float Function GetItemCharge(ObjectReference akSelf) Global
{Skyrim's enchantment charge and poisons; Fallout 4 weapons have no charge or poison.}
    Return 0.0
EndFunction

Float Function GetItemMaxCharge(ObjectReference akSelf) Global
{Skyrim's enchantment charge and poisons; Fallout 4 weapons have no charge or poison.}
    Return 0.0
EndFunction

ReferenceAlias Function GetNthReferenceAlias(ObjectReference akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNumReferenceAliases(ObjectReference akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Potion Function GetPoison(ObjectReference akSelf) Global
{Skyrim's enchantment charge and poisons; Fallout 4 weapons have no charge or poison.}
    Return None
EndFunction

ReferenceAlias[] Function GetReferenceAliases(ObjectReference akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Float Function GetTotalArmorWeight(ObjectReference akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Bool Function IsHarvested(ObjectReference akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsOffLimits(ObjectReference akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function ResetInventory(ObjectReference akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Bool Function SetDisplayName(ObjectReference akSelf, String name, Bool force = false) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function SetEnchantment(ObjectReference akSelf, Enchantment source, Float maxCharge) Global
{Skyrim's enchantment charge and poisons; Fallout 4 weapons have no charge or poison.}
EndFunction

Function SetItemCharge(ObjectReference akSelf, Float charge) Global
{Skyrim's enchantment charge and poisons; Fallout 4 weapons have no charge or poison.}
EndFunction

Function SetItemHealthPercent(ObjectReference akSelf, Float health) Global
{Not implemented. Does nothing.}
EndFunction

Function SetItemMaxCharge(ObjectReference akSelf, Float maxCharge) Global
{Skyrim's enchantment charge and poisons; Fallout 4 weapons have no charge or poison.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Outfit
; ---------------------------------------------------------------------------------------------------------

Form Function GetNthPart(Outfit akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNumParts(Outfit akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Perk
; ---------------------------------------------------------------------------------------------------------

LeveledItem Function GetNthEntryLeveledList(Perk akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNthEntryPriority(Perk akSelf, Int n) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Quest Function GetNthEntryQuest(Perk akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNthEntryRank(Perk akSelf, Int n) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Spell Function GetNthEntrySpell(Perk akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNthEntryStage(Perk akSelf, Int n) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

String Function GetNthEntryText(Perk akSelf, Int n) Global
{Not implemented. Returns "".}
    Return ""
EndFunction

Float Function GetNthEntryValue(Perk akSelf, Int n, Int i) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Int Function GetNumEntries(Perk akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Bool Function SetNthEntryLeveledList(Perk akSelf, Int n, LeveledItem lList) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function SetNthEntryPriority(Perk akSelf, Int n, Int priority) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function SetNthEntryQuest(Perk akSelf, Int n, Quest newQuest) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function SetNthEntryRank(Perk akSelf, Int n, Int rank) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function SetNthEntrySpell(Perk akSelf, Int n, Spell newSpell) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function SetNthEntryStage(Perk akSelf, Int n, Int stage) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function SetNthEntryText(Perk akSelf, Int n, String newText) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function SetNthEntryValue(Perk akSelf, Int n, Int i, Float value) Global
{Not implemented. Returns False.}
    Return False
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Potion
; ---------------------------------------------------------------------------------------------------------

Sound Function GetUseSound(Potion akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Bool Function IsFood(Potion akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsPoison(Potion akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Race
; ---------------------------------------------------------------------------------------------------------

Bool Function AllowPCDialogue(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function AllowPickpocket(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function AvoidsRoads(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function CanFly(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function CanSwim(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function CantOpenDoors(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function CanWalk(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function ClearAllowPCDialogue(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function ClearAllowPickpocket(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function ClearAvoidsRoads(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function ClearCantOpenDoors(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function ClearNoCombatInWater(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function ClearNoKNockdowns(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function ClearNoShadow(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function ClearRaceFlag(Race akSelf, Int n) Global
{Not implemented. Does nothing.}
EndFunction

VoiceType Function GetDefaultVoiceType(Race akSelf, Bool female) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Race Function GetNthPlayableRace(Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function GetNumPlayableRaces() Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Bool Function IsChildRace(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsImmobile(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsNotPushable(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsRaceFlagSet(Race akSelf, Int n) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function MakeCanFly(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeCanSwim(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeCanWalk(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeChildRace(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeImmobile(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeMobile(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeNoKnockdowns(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeNonChildRace(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeNonFlying(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeNonSwimming(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeNonWalking(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeNotPushable(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakePlayable(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakePushable(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function MakeUnplayable(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Bool Function NoCombatInWater(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function NoKnockdowns(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function NoShadow(Race akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function SetAllowPCDialogue(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function SetAllowPickpocket(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function SetAvoidsRoads(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function SetCantOpenDoors(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function SetDefaultVoiceType(Race akSelf, Bool female, VoiceType voice) Global
{Not implemented. Does nothing.}
EndFunction

Function SetNoCombatInWater(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function SetNoShadow(Race akSelf) Global
{Not implemented. Does nothing.}
EndFunction

Function SetRaceFlag(Race akSelf, Int n) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Shout
; ---------------------------------------------------------------------------------------------------------

Float Function GetNthRecoveryTime(Shout akSelf, Int n) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

WordOfPower Function GetNthWordOfPower(Shout akSelf, Int n) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Function SetNthRecoveryTime(Shout akSelf, Int n, Float time) Global
{Not implemented. Does nothing.}
EndFunction

Function SetNthSpell(Shout akSelf, Int n, Spell aSpell) Global
{Not implemented. Does nothing.}
EndFunction

Function SetNthWordOfPower(Shout akSelf, Int n, WordOfPower aWoop) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; SoulGem
; ---------------------------------------------------------------------------------------------------------

Int Function GetGemSize(SoulGem akSelf) Global
{Fallout 4 has no soul gems.}
    Return 0
EndFunction

Int Function GetSoulSize(SoulGem akSelf) Global
{Fallout 4 has no soul gems.}
    Return 0
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Sound
; ---------------------------------------------------------------------------------------------------------

Sound Function GetDescriptor(Sound akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

; ---------------------------------------------------------------------------------------------------------
; SoundDescriptor
; ---------------------------------------------------------------------------------------------------------

Float Function GetDecibelAttenuation(Sound akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Int Function GetDecibelVariance(Sound akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Int Function GetFrequencyShift(Sound akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Int Function GetFrequencyVariance(Sound akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Function SetDecibelAttenuation(Sound akSelf, Float dbAttenuation) Global
{Not implemented. Does nothing.}
EndFunction

Function SetDecibelVariance(Sound akSelf, Int dbVariance) Global
{Not implemented. Does nothing.}
EndFunction

Function SetFrequencyShift(Sound akSelf, Int frequencyShift) Global
{Not implemented. Does nothing.}
EndFunction

Function SetFrequencyVariance(Sound akSelf, Int frequencyVariance) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; SpawnerTask
; ---------------------------------------------------------------------------------------------------------

Function AddSpawn(Int handle, Form formToPlace, ObjectReference target, Float[] positionOffset, Float[] rotation, Int count = 1, Bool bForcePersist = false, Bool bInitiallyDisabled = false) Global
{Not implemented. Does nothing.}
EndFunction

Function Cancel(Int handle) Global
{Not implemented. Does nothing.}
EndFunction

ObjectReference[] Function Run(Int handle) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Int Function SpawnerTask_Create() Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Spell
; ---------------------------------------------------------------------------------------------------------

Int Function GetEffectiveMagickaCost(Spell akSelf, Actor caster) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Int Function GetMagickaCost(Spell akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

; ---------------------------------------------------------------------------------------------------------
; TextureSet
; ---------------------------------------------------------------------------------------------------------

String Function GetNthTexturePath(TextureSet akSelf, Int n) Global
{Not implemented. Returns "".}
    Return ""
EndFunction

Int Function GetNumTexturePaths(TextureSet akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Function SetNthTexturePath(TextureSet akSelf, Int n, String texturePath) Global
{Not implemented. Does nothing.}
EndFunction

; ---------------------------------------------------------------------------------------------------------
; UI
; ---------------------------------------------------------------------------------------------------------

Bool Function IsTextInputEnabled() Global
{Not implemented. Returns False.}
    Return False
EndFunction

; ---------------------------------------------------------------------------------------------------------
; UICallback
; ---------------------------------------------------------------------------------------------------------

Function PushBoolA(Int handle, Bool[] args) Global
{Not implemented. Does nothing.}
EndFunction

Function PushFloatA(Int handle, Float[] args) Global
{Not implemented. Does nothing.}
EndFunction

Function PushIntA(Int handle, Int[] args) Global
{Not implemented. Does nothing.}
EndFunction

Function PushStringA(Int handle, String[] args) Global
{Not implemented. Does nothing.}
EndFunction

Int Function UICallback_Create(String menuName, String target) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Function UICallback_PushBool(Int handle, Bool value) Global
{Not implemented. Does nothing.}
EndFunction

Function UICallback_PushFloat(Int handle, Float value) Global
{Not implemented. Does nothing.}
EndFunction

Function UICallback_PushInt(Int handle, Int value) Global
{Not implemented. Does nothing.}
EndFunction

Function UICallback_PushString(Int handle, String value) Global
{Not implemented. Does nothing.}
EndFunction

Function UICallback_Release(Int handle) Global
{Not implemented. Does nothing.}
EndFunction

Bool Function UICallback_Send(Int handle) Global
{Not implemented. Returns False.}
    Return False
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Weapon
; ---------------------------------------------------------------------------------------------------------

Int Function GetCritDamage(Weapon akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Spell Function GetCritEffect(Weapon akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

Bool Function GetCritEffectOnDeath(Weapon akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Static Function GetEquippedModel(Weapon akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

String Function GetResist(Weapon akSelf) Global
{Not implemented. Returns "".}
    Return ""
EndFunction

String Function GetSkill(Weapon akSelf) Global
{Not implemented. Returns "".}
    Return ""
EndFunction

Int Function GetWeaponType(Weapon akSelf) Global
{Not implemented. Returns 0.}
    Return 0
EndFunction

Bool Function IsBattleaxe(Weapon akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsBow(Weapon akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsDagger(Weapon akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsGreatsword(Weapon akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsMace(Weapon akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsStaff(Weapon akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsSword(Weapon akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsWarAxe(Weapon akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Bool Function IsWarhammer(Weapon akSelf) Global
{Not implemented. Returns False.}
    Return False
EndFunction

Function SetCritDamage(Weapon akSelf, Int damage) Global
{Not implemented. Does nothing.}
EndFunction

Function SetCritEffect(Weapon akSelf, Spell ce) Global
{Not implemented. Does nothing.}
EndFunction

Function SetCritEffectOnDeath(Weapon akSelf, Bool ceod) Global
{Not implemented. Does nothing.}
EndFunction

Function SetEquippedModel(Weapon akSelf, Static model) Global
{Not implemented. Does nothing.}
EndFunction

Function SetResist(Weapon akSelf, String resist) Global
{Not implemented. Does nothing.}
EndFunction

Function SetSkill(Weapon akSelf, String skill) Global
{Not implemented. Does nothing.}
EndFunction

Function SetWeaponType(Weapon akSelf, Int type) Global
{Not implemented. Does nothing.}
EndFunction

Weapon Function Weapon_GetTemplate(Weapon akSelf) Global
{Not implemented. Returns None.}
    Return None
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Weather
; ---------------------------------------------------------------------------------------------------------

Float Function GetFogDistance(Weather akSelf, Bool day, Int type) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetSunDamage(Weather akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetSunGlare(Weather akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetWindDirection(Weather akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

Float Function GetWindDirectionRange(Weather akSelf) Global
{Not implemented. Returns 0.0.}
    Return 0.0
EndFunction

; ---------------------------------------------------------------------------------------------------------
; WornObject
; ---------------------------------------------------------------------------------------------------------

String Function GetDisplayName(Actor akActor, Int handSlot, Int slotMask) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
    Return ""
EndFunction

Enchantment Function GetEnchantment(Actor akActor, Int handSlot, Int slotMask) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
    Return None
EndFunction

Float Function GetItemHealthPercent(Actor akActor, Int handSlot, Int slotMask) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
    Return 0.0
EndFunction

Function WornObject_CreateEnchantment(Actor akActor, Int handSlot, Int slotMask, Float maxCharge, MagicEffect[] effects, Float[] magnitudes, Int[] areas, Int[] durations) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
EndFunction

Float Function WornObject_GetItemCharge(Actor akActor, Int handSlot, Int slotMask) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
    Return 0.0
EndFunction

Float Function WornObject_GetItemMaxCharge(Actor akActor, Int handSlot, Int slotMask) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
    Return 0.0
EndFunction

ReferenceAlias Function WornObject_GetNthReferenceAlias(Actor akActor, Int handSlot, Int slotMask, Int n) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
    Return None
EndFunction

Int Function WornObject_GetNumReferenceAliases(Actor akActor, Int handSlot, Int slotMask) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
    Return 0
EndFunction

Potion Function WornObject_GetPoison(Actor akActor, Int handSlot, Int slotMask) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
    Return None
EndFunction

ReferenceAlias[] Function WornObject_GetReferenceAliases(Actor akActor, Int handSlot, Int slotMask) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
    Return None
EndFunction

Bool Function WornObject_SetDisplayName(Actor akActor, Int handSlot, Int slotMask, String name, Bool force = false) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
    Return False
EndFunction

Function WornObject_SetEnchantment(Actor akActor, Int handSlot, Int slotMask, Enchantment source, Float maxCharge) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
EndFunction

Function WornObject_SetItemHealthPercent(Actor akActor, Int handSlot, Int slotMask, Float health) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
EndFunction

Function WornObject_SetItemMaxCharge(Actor akActor, Int handSlot, Int slotMask, Float maxCharge) Global
{Skyrim's per-hand worn instance data (charge, poison, enchantment); Fallout 4 weapons and armor carry instance data through object mods instead.}
EndFunction
