//! Skyrim SE condition functions with an FO4 lowering: (Skyrim id, FO4 id, parameter 1 kind,
//! parameter 2 kind). A Skyrim condition whose function is not here has no FO4 counterpart.

/// How a CTDA parameter reads: plain bytes, a FormID (an alias id or package-data index when the
/// condition's alias / package-data flags say so), or a Skyrim actor-value index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum P {
    Raw,
    Ref,
    AliasableRef,
    Av,
}

/// The lowering of Skyrim function `id`, or of the FO4 id a lowered row was renumbered to (the decoder
/// rewrites the id, and the normaliser reads the shape again from the rewritten bytes).
pub fn lookup(id: u16) -> Option<(u16, P, P)> {
    rows().find(|r| r.0 == id || (r.1 == id && r.0 != r.1)).map(|r| (r.1, r.2, r.3))
}

/// Skyrim player-only functions FO4 lacks, lowered to the actor function run on the player:
/// GetPCIsClass, GetPCIsRace, GetPCIsSex, GetPCInFaction → GetIsClass, GetIsRace, GetIsSex, GetInFaction.
pub const PLAYER_CONDITIONS: &[(u16, u16, P, P)] =
    &[(129, 68, P::Ref, P::Raw), (130, 69, P::Ref, P::Raw), (131, 70, P::Raw, P::Raw), (132, 71, P::Ref, P::Raw)];

pub fn runs_on_player(id: u16) -> bool {
    PLAYER_CONDITIONS.iter().any(|r| r.0 == id)
}

fn rows() -> impl Iterator<Item = &'static (u16, u16, P, P)> {
    SKYRIM_FO4_CONDITIONS.iter().chain(PLAYER_CONDITIONS)
}

/// Skyrim's furniture entry-point bits sit in the marker's high half (Front = 0x10000); FO4's
/// `IsFurnitureEntryType` tests the same bits in the low half (Fallout4.esm's IDLEs pass 1, 2, 4, 8, 0x10).
pub const SKYRIM_IS_FURNITURE_ENTRY_TYPE: u16 = 614;

/// Skyrim-only functions with no FO4 counterpart, and the value each reads in FO4's world: no shouts, no
/// flying mounts, no quick or instant furniture transitions, no Skyrim furniture state. The condition is
/// then decided by its own comparison, so `IsFurnitureAnimType(Lay) == 1` fails where
/// `IsFurnitureAnimType(Lay) != 1` holds.
pub const SKYRIM_ONLY_FUNCTION_VALUES: &[(u16, f32)] = &[
    (434, 0.0), // GetDialogueEmotion: Neutral, so the neutral talking idles stay reachable
    (435, 0.0), // GetDialogueEmotionValue: below the >= 50 the expressive idles need
    (579, 0.0), // GetEquippedShout
    (613, 0.0), // IsFurnitureAnimType
    (631, 0.0), // IsEnteringInteractionQuick
    (637, 0.0), // IsExitingInstant
    (644, 0.0), // IsInFurnitureState
    (659, 0.0), // EPTemperingItemIsEnchanted: FO4 tempering has no enchanted-item case
    (664, -1.0), // GetReplacedItemType: -1 is Skyrim's "nothing replaced"
    (676, 0.0), // GetCurrentShoutVariation
    (703, 0.0), // IsExitingInteractionQuick
    (730, 0.0), // IsOnFlyingMount
    (732, 0.0), // IsFlyingMountPatrolQueud
    (733, 0.0), // IsFlyingMountFastTravelling
];

pub fn skyrim_only_value(id: u16) -> Option<f32> {
    SKYRIM_ONLY_FUNCTION_VALUES.iter().find(|r| r.0 == id).map(|r| r.1)
}

/// Skyrim functions without an FO4 lowering whose parameter 1 is a FormID (xEdit wbDefinitionsTES5).
const UNLOWERED_REF_PARAMETER_1: [u16; 8] = [53, 79, 378, 381, 579, 630, 660, 691];

/// Byte offsets of the FormIDs in a 32-byte Skyrim `CTDA` (source function ids): the global comparison
/// value, FormID parameters, and the run-on reference.
pub fn source_formid_offsets(d: &[u8]) -> Vec<usize> {
    let mut offsets = Vec::new();
    if d.len() != 32 {
        return offsets;
    }
    let flags = d[0];
    if flags & 0x04 != 0 {
        offsets.push(4);
    }
    let id = u16::from_le_bytes([d[8], d[9]]);
    let is_ref = |p: P| p == P::Ref || (p == P::AliasableRef && flags & (0x02 | 0x08) == 0);
    match rows().find(|r| r.0 == id) {
        Some(&(_, _, p1, p2)) => {
            offsets.extend([(12, p1), (16, p2)].into_iter().filter(|&(_, p)| is_ref(p)).map(|(o, _)| o));
        }
        None if UNLOWERED_REF_PARAMETER_1.contains(&id) => offsets.push(12),
        None => {}
    }
    if u32::from_le_bytes(d[20..24].try_into().unwrap()) == 2 {
        offsets.push(24);
    }
    offsets
}

// From xEdit's wbDefinitionsTES5/FO4 condition tables: every Skyrim SE function with an FO4 function of the
// same (or Location/Value-renamed) name whose parameter kinds agree, plus 614 and 680 (the same engine
// function under a new parameter or name). The other 36 have no FO4 lowering.
pub const SKYRIM_FO4_CONDITIONS: &[(u16, u16, P, P)] = &[
    (0, 0, P::Raw, P::Raw), // GetWantBlocking
    (1, 1, P::AliasableRef, P::Raw), // GetDistance
    (5, 5, P::Raw, P::Raw), // GetLocked
    (6, 6, P::Raw, P::Raw), // GetPos
    (8, 8, P::Raw, P::Raw), // GetAngle
    (10, 10, P::Raw, P::Raw), // GetStartingPos
    (11, 11, P::Raw, P::Raw), // GetStartingAngle
    (12, 12, P::Raw, P::Raw), // GetSecondsPassed
    (14, 14, P::Av, P::Raw), // GetActorValue -> GetValue
    (18, 18, P::Raw, P::Raw), // GetCurrentTime
    (24, 24, P::Raw, P::Raw), // GetScale
    (25, 25, P::Raw, P::Raw), // IsMoving
    (26, 26, P::Raw, P::Raw), // IsTurning
    (27, 27, P::AliasableRef, P::Raw), // GetLineOfSight
    (32, 32, P::AliasableRef, P::Raw), // GetInSameCell
    (35, 35, P::Raw, P::Raw), // GetDisabled
    (36, 36, P::Raw, P::Raw), // MenuMode
    (39, 39, P::Raw, P::Raw), // GetDisease
    (41, 41, P::Raw, P::Raw), // GetClothingValue
    (42, 42, P::AliasableRef, P::Raw), // SameFaction
    (43, 43, P::AliasableRef, P::Raw), // SameRace
    (44, 44, P::AliasableRef, P::Raw), // SameSex
    (45, 45, P::AliasableRef, P::Raw), // GetDetected
    (46, 46, P::Raw, P::Raw), // GetDead
    (47, 47, P::Ref, P::Raw), // GetItemCount
    (48, 48, P::Raw, P::Raw), // GetGold
    (49, 49, P::Raw, P::Raw), // GetSleeping
    (50, 50, P::Raw, P::Raw), // GetTalkedToPC
    (56, 56, P::Ref, P::Raw), // GetQuestRunning
    (58, 58, P::Ref, P::Raw), // GetStage
    (59, 59, P::Ref, P::Raw), // GetStageDone
    (60, 60, P::Ref, P::AliasableRef), // GetFactionRankDifference
    (61, 61, P::Raw, P::Raw), // GetAlarmed
    (62, 62, P::Raw, P::Raw), // IsRaining
    (63, 63, P::Raw, P::Raw), // GetAttacked
    (64, 64, P::Raw, P::Raw), // GetIsCreature
    (65, 65, P::Raw, P::Raw), // GetLockLevel
    (66, 66, P::AliasableRef, P::Raw), // GetShouldAttack
    (67, 67, P::Ref, P::Raw), // GetInCell
    (68, 68, P::Ref, P::Raw), // GetIsClass
    (69, 69, P::Ref, P::Raw), // GetIsRace
    (70, 70, P::Raw, P::Raw), // GetIsSex
    (71, 71, P::Ref, P::Raw), // GetInFaction
    (72, 72, P::Ref, P::Raw), // GetIsID
    (73, 73, P::Ref, P::Raw), // GetFactionRank
    (74, 74, P::Ref, P::Raw), // GetGlobalValue
    (75, 75, P::Raw, P::Raw), // IsSnowing
    (77, 77, P::Raw, P::Raw), // GetRandomPercent
    (80, 80, P::Raw, P::Raw), // GetLevel
    (81, 81, P::Raw, P::Raw), // IsRotating
    (84, 84, P::Ref, P::Raw), // GetDeadCount
    (91, 91, P::Raw, P::Raw), // GetIsAlerted
    (98, 98, P::Raw, P::Raw), // GetPlayerControlsDisabled
    (99, 99, P::AliasableRef, P::Raw), // GetHeadingAngle
    (101, 101, P::Raw, P::Raw), // IsWeaponMagicOut
    (102, 102, P::Raw, P::Raw), // IsTorchOut
    (103, 103, P::Raw, P::Raw), // IsShieldOut
    (106, 106, P::Raw, P::Raw), // IsFacingUp
    (107, 107, P::Raw, P::Raw), // GetKnockedState
    (108, 108, P::Raw, P::Raw), // GetWeaponAnimType
    (109, 109, P::Av, P::Raw), // IsWeaponSkillType
    (110, 110, P::Raw, P::Raw), // GetCurrentAIPackage
    (111, 111, P::Raw, P::Raw), // IsWaiting
    (112, 112, P::Raw, P::Raw), // IsIdlePlaying
    (116, 116, P::Raw, P::Raw), // IsIntimidatedbyPlayer
    (117, 117, P::Ref, P::Raw), // IsPlayerInRegion
    (118, 118, P::Raw, P::Raw), // GetActorAggroRadiusViolated
    (122, 122, P::AliasableRef, P::Raw), // GetCrime
    (123, 123, P::Raw, P::Raw), // IsGreetingPlayer
    (125, 125, P::Raw, P::Raw), // IsGuard
    (127, 127, P::Raw, P::Raw), // HasBeenEaten
    (128, 128, P::Raw, P::Raw), // GetStaminaPercentage
    (133, 133, P::Raw, P::Raw), // SameFactionAsPC
    (134, 134, P::Raw, P::Raw), // SameRaceAsPC
    (135, 135, P::Raw, P::Raw), // SameSexAsPC
    (136, 136, P::AliasableRef, P::Raw), // GetIsReference
    (141, 141, P::Raw, P::Raw), // IsTalking
    (143, 143, P::Raw, P::Raw), // GetCurrentAIProcedure
    (144, 144, P::Raw, P::Raw), // GetTrespassWarningLevel
    (145, 145, P::Raw, P::Raw), // IsTrespassing
    (146, 146, P::Raw, P::Raw), // IsInMyOwnedCell
    (147, 147, P::Raw, P::Raw), // GetWindSpeed
    (148, 148, P::Raw, P::Raw), // GetCurrentWeatherPercent
    (149, 149, P::Ref, P::Raw), // GetIsCurrentWeather
    (150, 150, P::Raw, P::Raw), // IsContinuingPackagePCNear
    (152, 152, P::Ref, P::Raw), // GetIsCrimeFaction
    (153, 153, P::Raw, P::Raw), // CanHaveFlames
    (154, 154, P::Raw, P::Raw), // HasFlames
    (157, 157, P::Raw, P::Raw), // GetOpenState
    (159, 159, P::Raw, P::Raw), // GetSitting
    (161, 161, P::AliasableRef, P::Raw), // GetIsCurrentPackage
    (162, 162, P::AliasableRef, P::Raw), // IsCurrentFurnitureRef
    (163, 163, P::Ref, P::Raw), // IsCurrentFurnitureObj
    (170, 170, P::Raw, P::Raw), // GetDayOfWeek
    (172, 172, P::AliasableRef, P::Raw), // GetTalkedToPCParam
    (175, 175, P::Raw, P::Raw), // IsPCSleeping
    (176, 176, P::Raw, P::Raw), // IsPCAMurderer
    (180, 180, P::AliasableRef, P::Ref), // HasSameEditorLocAsRef -> HasSameEditorLocationAsRef
    (181, 181, P::Raw, P::Ref), // HasSameEditorLocAsRefAlias -> HasSameEditorLocationAsRefAlias
    (182, 182, P::Ref, P::Raw), // GetEquipped
    (185, 185, P::Raw, P::Raw), // IsSwimming
    (190, 190, P::Raw, P::Raw), // GetAmountSoldStolen
    (192, 192, P::Raw, P::Raw), // GetIgnoreCrime
    (193, 193, P::Ref, P::Raw), // GetPCExpelled
    (195, 195, P::Ref, P::Raw), // GetPCFactionMurder
    (197, 197, P::Ref, P::Raw), // GetPCEnemyofFaction
    (199, 199, P::Ref, P::Raw), // GetPCFactionAttack
    (203, 203, P::Raw, P::Raw), // GetDestroyed
    (214, 214, P::Ref, P::Raw), // HasMagicEffect
    (215, 215, P::Raw, P::Raw), // GetDefaultOpen
    (223, 223, P::Ref, P::Raw), // IsSpellTarget
    (224, 224, P::Raw, P::Raw), // GetVATSMode
    (225, 225, P::Raw, P::Raw), // GetPersuasionNumber
    (226, 226, P::Raw, P::Raw), // GetVampireFeed
    (227, 227, P::Raw, P::Raw), // GetCannibal
    (228, 228, P::Ref, P::Raw), // GetIsClassDefault
    (229, 229, P::Raw, P::Raw), // GetClassDefaultMatch
    (230, 230, P::Ref, P::AliasableRef), // GetInCellParam
    (235, 235, P::Raw, P::Raw), // GetVatsTargetHeight
    (237, 237, P::Raw, P::Raw), // GetIsGhost
    (242, 242, P::Raw, P::Raw), // GetUnconscious
    (244, 244, P::Raw, P::Raw), // GetRestrained
    (246, 246, P::Ref, P::Raw), // GetIsUsedItem
    (247, 247, P::Raw, P::Raw), // GetIsUsedItemType
    (248, 248, P::Ref, P::Raw), // IsScenePlaying
    (249, 249, P::Raw, P::Raw), // IsInDialogueWithPlayer
    (250, 250, P::Ref, P::Raw), // GetLocationCleared
    (254, 254, P::Raw, P::Raw), // GetIsPlayableRace
    (255, 255, P::Raw, P::Raw), // GetOffersServicesNow
    (258, 258, P::AliasableRef, P::Ref), // HasAssociationType
    (259, 259, P::AliasableRef, P::Raw), // HasFamilyRelationship
    (261, 261, P::AliasableRef, P::Raw), // HasParentRelationship
    (262, 262, P::Ref, P::Raw), // IsWarningAbout
    (263, 263, P::Raw, P::Raw), // IsWeaponOut
    (264, 264, P::Ref, P::Raw), // HasSpell
    (265, 265, P::Raw, P::Raw), // IsTimePassing
    (266, 266, P::Raw, P::Raw), // IsPleasant
    (267, 267, P::Raw, P::Raw), // IsCloudy
    (274, 274, P::Raw, P::Raw), // IsSmallBump
    (277, 277, P::Av, P::Raw), // GetBaseActorValue -> GetBaseValue
    (278, 278, P::Ref, P::Raw), // IsOwner
    (280, 280, P::Ref, P::Ref), // IsCellOwner
    (282, 282, P::Raw, P::Raw), // IsHorseStolen
    (285, 285, P::Raw, P::Raw), // IsLeftUp
    (286, 286, P::Raw, P::Raw), // IsSneaking
    (287, 287, P::Raw, P::Raw), // IsRunning
    (288, 288, P::Raw, P::Raw), // GetFriendHit
    (289, 289, P::Raw, P::Raw), // IsInCombat
    (300, 300, P::Raw, P::Raw), // IsInInterior
    (304, 304, P::Raw, P::Raw), // IsWaterObject
    (305, 305, P::Raw, P::Raw), // GetPlayerAction
    (306, 306, P::Raw, P::Raw), // IsActorUsingATorch
    (309, 309, P::Raw, P::Raw), // IsXBox
    (310, 310, P::Ref, P::Raw), // GetInWorldspace
    (312, 312, P::Raw, P::Raw), // GetPCMiscStat
    (313, 313, P::Raw, P::Raw), // GetPairedAnimation
    (314, 314, P::Raw, P::Raw), // IsActorAVictim
    (315, 315, P::Raw, P::Raw), // GetTotalPersuasionNumber
    (318, 318, P::Raw, P::Raw), // GetIdleDoneOnce
    (320, 320, P::Raw, P::Raw), // GetNoRumors
    (323, 323, P::Raw, P::Raw), // GetCombatState
    (325, 325, P::Raw, P::Raw), // GetWithinPackageLocation
    (327, 327, P::Raw, P::Raw), // IsRidingMount
    (329, 329, P::Raw, P::Raw), // IsFleeing
    (332, 332, P::Raw, P::Raw), // IsInDangerousWater
    (338, 338, P::Raw, P::Raw), // GetIgnoreFriendlyHits
    (339, 339, P::Raw, P::Raw), // IsPlayersLastRiddenMount
    (353, 353, P::Raw, P::Raw), // IsActor
    (354, 354, P::Raw, P::Raw), // IsEssential
    (358, 358, P::Raw, P::Raw), // IsPlayerMovingIntoNewSpace
    (359, 359, P::Ref, P::Raw), // GetInCurrentLoc -> GetInCurrentLocation
    (360, 360, P::Raw, P::Raw), // GetInCurrentLocAlias -> GetInCurrentLocationAlias
    (361, 361, P::Raw, P::Raw), // GetTimeDead
    (362, 362, P::Ref, P::Raw), // HasLinkedRef
    (365, 365, P::Raw, P::Raw), // IsChild
    (366, 366, P::Ref, P::Raw), // GetStolenItemValueNoCrime
    (367, 367, P::Raw, P::Raw), // GetLastPlayerAction
    (368, 368, P::Raw, P::Raw), // IsPlayerActionActive
    (370, 370, P::AliasableRef, P::Raw), // IsTalkingActivatorActor
    (372, 372, P::Ref, P::Raw), // IsInList
    (373, 373, P::Ref, P::Raw), // GetStolenItemValue
    (375, 375, P::Ref, P::Raw), // GetCrimeGoldViolent
    (376, 376, P::Ref, P::Raw), // GetCrimeGoldNonviolent
    (390, 390, P::Raw, P::Raw), // GetHitLocation
    (391, 391, P::Raw, P::Raw), // IsPC1stPerson
    (396, 396, P::Raw, P::Raw), // GetCauseofDeath
    (397, 397, P::Raw, P::Raw), // IsLimbGone
    (398, 398, P::Ref, P::Raw), // IsWeaponInList
    (402, 402, P::Raw, P::Raw), // IsBribedbyPlayer
    (403, 403, P::AliasableRef, P::Raw), // GetRelationshipRank
    (407, 407, P::Raw, P::Raw), // GetVATSValue
    (408, 408, P::AliasableRef, P::Raw), // IsKiller
    (409, 409, P::Ref, P::Raw), // IsKillerObject
    (410, 410, P::Ref, P::Ref), // GetFactionCombatReaction
    (414, 414, P::AliasableRef, P::Raw), // Exists
    (415, 415, P::Raw, P::Raw), // GetGroupMemberCount
    (416, 416, P::Raw, P::Raw), // GetGroupTargetCount
    (426, 426, P::Ref, P::Raw), // GetIsVoiceType
    (427, 427, P::Raw, P::Raw), // GetPlantedExplosive
    (429, 429, P::Raw, P::Raw), // IsScenePackageRunning
    (430, 430, P::Raw, P::Raw), // GetHealthPercentage
    (432, 432, P::Raw, P::Raw), // GetIsObjectType
    (437, 437, P::Raw, P::Raw), // GetIsCreatureType
    (444, 444, P::Ref, P::Raw), // GetInCurrentLocFormList -> GetInCurrentLocationFormList
    (445, 445, P::Ref, P::Raw), // GetInZone
    (446, 446, P::Raw, P::Raw), // GetVelocity
    (447, 447, P::Raw, P::Raw), // GetGraphVariableFloat
    (448, 448, P::Ref, P::Raw), // HasPerk
    (449, 449, P::AliasableRef, P::Raw), // GetFactionRelation
    (450, 450, P::Ref, P::Raw), // IsLastIdlePlayed
    (453, 453, P::Raw, P::Raw), // GetPlayerTeammate
    (454, 454, P::Raw, P::Raw), // GetPlayerTeammateCount
    (458, 458, P::Raw, P::Raw), // GetActorCrimePlayerEnemy
    (459, 459, P::Ref, P::Raw), // GetCrimeGold
    (463, 463, P::AliasableRef, P::Raw), // IsPlayerGrabbedRef
    (465, 465, P::Ref, P::Raw), // GetKeywordItemCount
    (470, 470, P::Raw, P::Raw), // GetDestructionStage
    (473, 473, P::Raw, P::Raw), // GetIsAlignment
    (476, 476, P::Raw, P::Raw), // IsProtected
    (477, 477, P::AliasableRef, P::Raw), // GetThreatRatio
    (479, 479, P::Ref, P::Raw), // GetIsUsedItemEquipType
    (487, 487, P::Raw, P::Raw), // IsCarryable
    (488, 488, P::Raw, P::Raw), // GetConcussed
    (491, 491, P::Raw, P::Raw), // GetMapMarkerVisible
    (493, 493, P::Ref, P::Raw), // PlayerKnows
    (494, 494, P::Av, P::Raw), // GetPermanentActorValue -> GetPermanentValue
    (495, 495, P::Raw, P::Raw), // GetKillingBlowLimb
    (497, 497, P::Raw, P::Raw), // CanPayCrimeGold
    (499, 499, P::Raw, P::Raw), // GetDaysInJail
    (500, 500, P::Raw, P::Raw), // EPAlchemyGetMakingPoison
    (501, 501, P::Ref, P::Raw), // EPAlchemyEffectHasKeyword
    (503, 503, P::Raw, P::Raw), // GetAllowWorldInteractions
    (508, 508, P::Raw, P::Raw), // GetLastHitCritical
    (513, 513, P::AliasableRef, P::Raw), // IsCombatTarget
    (515, 515, P::AliasableRef, P::Raw), // GetVATSRightAreaFree
    (516, 516, P::AliasableRef, P::Raw), // GetVATSLeftAreaFree
    (517, 517, P::AliasableRef, P::Raw), // GetVATSBackAreaFree
    (518, 518, P::AliasableRef, P::Raw), // GetVATSFrontAreaFree
    (519, 519, P::Raw, P::Raw), // GetLockIsBroken -> GetIsLockBroken
    (520, 520, P::Raw, P::Raw), // IsPS3
    (522, 522, P::AliasableRef, P::Raw), // GetVATSRightTargetVisible
    (523, 523, P::AliasableRef, P::Raw), // GetVATSLeftTargetVisible
    (524, 524, P::AliasableRef, P::Raw), // GetVATSBackTargetVisible
    (525, 525, P::AliasableRef, P::Raw), // GetVATSFrontTargetVisible
    (528, 528, P::Raw, P::Raw), // IsInCriticalStage
    (530, 530, P::Raw, P::Raw), // GetXPForNextLevel
    (533, 533, P::Ref, P::Raw), // GetInfamy
    (534, 534, P::Ref, P::Raw), // GetInfamyViolent
    (535, 535, P::Ref, P::Raw), // GetInfamyNonViolent
    (543, 543, P::Ref, P::Raw), // GetQuestCompleted
    (547, 547, P::Raw, P::Raw), // IsGoreDisabled
    (550, 550, P::Ref, P::Raw), // IsSceneActionComplete
    (552, 552, P::Ref, P::Raw), // GetSpellUsageNum
    (554, 554, P::Raw, P::Raw), // GetActorsInHigh
    (555, 555, P::Raw, P::Raw), // HasLoaded3D
    (560, 560, P::Ref, P::Raw), // HasKeyword
    (561, 561, P::Ref, P::Raw), // HasRefType
    (562, 562, P::Ref, P::Raw), // LocationHasKeyword
    (563, 563, P::Ref, P::Raw), // LocationHasRefType
    (565, 565, P::Ref, P::Raw), // GetIsEditorLocation
    (566, 566, P::Raw, P::Raw), // GetIsAliasRef
    (567, 567, P::Raw, P::Raw), // GetIsEditorLocAlias -> GetIsEditorLocationAlias
    (568, 568, P::Raw, P::Raw), // IsSprinting
    (569, 569, P::Raw, P::Raw), // IsBlocking
    (570, 570, P::Raw, P::Raw), // HasEquippedSpell
    (571, 571, P::Raw, P::Raw), // GetCurrentCastingType
    (572, 572, P::Raw, P::Raw), // GetCurrentDeliveryType
    (574, 574, P::Raw, P::Raw), // GetAttackState
    (576, 576, P::Raw, P::Ref), // GetEventData
    (577, 577, P::AliasableRef, P::AliasableRef), // IsCloserToAThanB
    (580, 580, P::Raw, P::Raw), // IsBleedingOut
    (584, 584, P::AliasableRef, P::Raw), // GetRelativeAngle
    (589, 589, P::Raw, P::Raw), // GetMovementDirection
    (590, 590, P::Raw, P::Raw), // IsInScene
    (591, 591, P::Ref, P::Ref), // GetRefTypeDeadCount
    (592, 592, P::Ref, P::Ref), // GetRefTypeAliveCount
    (594, 594, P::Raw, P::Raw), // GetIsFlying
    (595, 595, P::Ref, P::Raw), // IsCurrentSpell
    (596, 596, P::Raw, P::Ref), // SpellHasKeyword
    (597, 597, P::Raw, P::Raw), // GetEquippedItemType
    (598, 598, P::Raw, P::Raw), // GetLocationAliasCleared
    (600, 600, P::Raw, P::Ref), // GetLocAliasRefTypeDeadCount -> GetLocationAliasRefTypeDeadCount
    (601, 601, P::Raw, P::Ref), // GetLocAliasRefTypeAliveCount -> GetLocationAliasRefTypeAliveCount
    (602, 602, P::Raw, P::Raw), // IsWardState
    (603, 603, P::AliasableRef, P::Ref), // IsInSameCurrentLocAsRef -> IsInSameCurrentLocationAsRef
    (604, 604, P::Raw, P::Ref), // IsInSameCurrentLocAsRefAlias -> IsInSameCurrentLocationAsRefAlias
    (605, 605, P::Raw, P::Ref), // LocAliasIsLocation -> LocationAliasIsLocation
    (606, 606, P::Ref, P::Ref), // GetKeywordDataForLocation
    (608, 608, P::Raw, P::Ref), // GetKeywordDataForAlias
    (610, 610, P::Raw, P::Ref), // LocAliasHasKeyword -> LocationAliasHasKeyword
    (611, 611, P::Raw, P::Raw), // IsNullPackageData
    (612, 612, P::Raw, P::Raw), // GetNumericPackageData
    (615, 615, P::Raw, P::Raw), // GetHighestRelationshipRank
    (616, 616, P::Raw, P::Raw), // GetLowestRelationshipRank
    (617, 617, P::Ref, P::Raw), // HasAssociationTypeAny
    (618, 618, P::Raw, P::Raw), // HasFamilyRelationshipAny
    (619, 619, P::Raw, P::Raw), // GetPathingTargetOffset
    (620, 620, P::Raw, P::Raw), // GetPathingTargetAngleOffset
    (621, 621, P::Raw, P::Raw), // GetPathingTargetSpeed
    (622, 622, P::Raw, P::Raw), // GetPathingTargetSpeedAngle
    (623, 623, P::Raw, P::Raw), // GetMovementSpeed
    (624, 624, P::AliasableRef, P::Raw), // GetInContainer
    (625, 625, P::Ref, P::Raw), // IsLocationLoaded
    (626, 626, P::Raw, P::Raw), // IsLocAliasLoaded -> IsLocationAliasLoaded
    (627, 627, P::Raw, P::Raw), // IsDualCasting
    (629, 629, P::Ref, P::Raw), // GetVMQuestVariable
    (632, 632, P::Raw, P::Raw), // IsCasting
    (633, 633, P::Raw, P::Raw), // GetFlyingState
    (635, 635, P::Raw, P::Raw), // IsInFavorState
    (636, 636, P::Raw, P::Raw), // HasTwoHandedWeaponEquipped
    (638, 638, P::Raw, P::Raw), // IsInFriendStateWithPlayer -> IsInFriendStatewithPlayer
    (639, 639, P::AliasableRef, P::Raw), // GetWithinDistance
    (640, 640, P::Av, P::Raw), // GetActorValuePercent -> GetValuePercent
    (641, 641, P::Raw, P::Raw), // IsUnique
    (642, 642, P::Raw, P::Raw), // GetLastBumpDirection
    (645, 645, P::Raw, P::Raw), // GetIsInjured
    (646, 646, P::Raw, P::Raw), // GetIsCrashLandRequest
    (647, 647, P::Raw, P::Raw), // GetIsHastyLandRequest
    (650, 650, P::AliasableRef, P::Ref), // IsLinkedTo
    (651, 651, P::Ref, P::Raw), // GetKeywordDataForCurrentLocation
    (652, 652, P::AliasableRef, P::Raw), // GetInSharedCrimeFaction
    (654, 654, P::Raw, P::Raw), // GetBribeSuccess
    (655, 655, P::Raw, P::Raw), // GetIntimidateSuccess
    (656, 656, P::Raw, P::Raw), // GetArrestedState
    (657, 657, P::Raw, P::Raw), // GetArrestingActor
    (672, 672, P::Raw, P::Raw), // IsAttacking
    (673, 673, P::Raw, P::Raw), // IsPowerAttacking
    (674, 674, P::Raw, P::Raw), // IsLastHostileActor
    (675, 675, P::Raw, P::Raw), // GetGraphVariableInt
    (678, 678, P::AliasableRef, P::Raw), // ShouldAttackKill
    (682, 682, P::Ref, P::Raw), // WornHasKeyword
    (683, 683, P::Raw, P::Raw), // GetPathingCurrentSpeed
    (684, 684, P::Raw, P::Raw), // GetPathingCurrentSpeedAngle
    (693, 693, P::Ref, P::Raw), // EPMagic_SpellHasKeyword
    (694, 694, P::Raw, P::Raw), // GetNoBleedoutRecovery
    (696, 696, P::Av, P::Raw), // EPMagic_SpellHasSkill
    (697, 697, P::Ref, P::Raw), // IsAttackType
    (698, 698, P::Raw, P::Raw), // IsAllowedToFly
    (699, 699, P::Ref, P::Raw), // HasMagicEffectKeyword
    (700, 700, P::Raw, P::Raw), // IsCommandedActor
    (701, 701, P::Raw, P::Raw), // IsStaggered
    (702, 702, P::Raw, P::Raw), // IsRecoiling
    (704, 704, P::Raw, P::Raw), // IsPathing
    (705, 705, P::AliasableRef, P::Raw), // GetShouldHelp
    (706, 706, P::Raw, P::Raw), // HasBoundWeaponEquipped
    (707, 707, P::Ref, P::Raw), // GetCombatTargetHasKeyword
    (709, 709, P::Raw, P::Raw), // GetCombatGroupMemberCount
    (710, 710, P::Raw, P::Raw), // IsIgnoringCombat
    (711, 711, P::Raw, P::Raw), // GetLightLevel
    (713, 713, P::Ref, P::Raw), // SpellHasCastingPerk
    (714, 714, P::Raw, P::Raw), // IsBeingRidden
    (715, 715, P::Raw, P::Raw), // IsUndead
    (716, 716, P::Raw, P::Raw), // GetRealHoursPassed
    (718, 718, P::Raw, P::Raw), // IsUnlockedDoor
    (719, 719, P::AliasableRef, P::Raw), // IsHostileToActor
    (720, 720, P::AliasableRef, P::Raw), // GetTargetHeight
    (721, 721, P::Raw, P::Raw), // IsPoison
    (722, 722, P::Ref, P::Raw), // WornApparelHasKeywordCount
    (723, 723, P::Raw, P::Raw), // GetItemHealthPercent
    (724, 724, P::Raw, P::Raw), // EffectWasDualCast
    (725, 725, P::Raw, P::Raw), // GetKnockedStateEnum -> GetKnockStateEnum
    (726, 726, P::Raw, P::Raw), // DoesNotExist
    (614, 439, P::Raw, P::Raw), // IsFurnitureEntryType
    (680, 680, P::Raw, P::Raw), // GetActivatorHeight -> GetActivationHeight
    (731, 735, P::Raw, P::Raw), // CanFlyHere
    (734, 769, P::Raw, P::Raw), // IsOverEncumbered
];
