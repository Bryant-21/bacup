ScriptName B21_LotW_LegacyPerkEffect Extends ActiveMagicEffect
{FO3/FNV perk behaviour FO4 has no entry point for. BACUP gives each such perk an ability whose single effect
(B21_LegacyPerkRuntimeEffect_<mode>) runs this script with the Mode property set
(crates/conv_rules_legacy/src/translate/legacy_perks.rs, Mode). Ships with B21_LegendsOfTheWasteland.}

Int Property Mode Auto Const

Int Property WellRestedOnSleep = 1 AutoReadOnly
Int Property CureRadsOnSleep = 2 AutoReadOnly
Int Property MysteriousStranger = 3 AutoReadOnly
Int Property FastTravelEncumbered = 4 AutoReadOnly
Int Property SpeedBoost = 5 AutoReadOnly
; Not a perk: a leveled list's "spawn nothing" actor, which FO3/FNV killed from its own OnLoad script.
Int Property RemoveOnLoad = 6 AutoReadOnly
Int Property KnockDown = 7 AutoReadOnly

Float Property SpeedBonus = 10.0 AutoReadOnly

Actor target
; The FO4 perk this effect granted, removed again when the effect ends (None when the actor already had it).
Perk granted

Event OnEffectStart(Actor akTarget, Actor akCaster)
    target = akTarget
    If Mode == WellRestedOnSleep || Mode == CureRadsOnSleep
        RegisterForPlayerSleep()
    ElseIf Mode == MysteriousStranger
        ; Fallout4.esm MysteriousStranger01: the engine keys the stranger on this perk.
        Grant(0x04C929)
    ElseIf Mode == FastTravelEncumbered
        ; Fallout4.esm StrongBack04: fast travel while over-encumbered.
        Grant(0x1D2489)
    ElseIf Mode == SpeedBoost
        target.ModValue(Fallout4ActorValue(0x0002DA), SpeedBonus)
    ElseIf Mode == KnockDown
        If akCaster != None && !akTarget.IsDead()
            akCaster.PushActorAway(akTarget, 5.0)
        EndIf
    ElseIf Mode == RemoveOnLoad
        target.Disable()
        target.Delete()
    EndIf
EndEvent

Event OnEffectFinish(Actor akTarget, Actor akCaster)
    If granted != None
        akTarget.RemovePerk(granted)
        granted = None
    EndIf
    If Mode == SpeedBoost
        akTarget.ModValue(Fallout4ActorValue(0x0002DA), -SpeedBonus)
    EndIf
EndEvent

Event OnPlayerSleepStop(Bool abInterrupted, ObjectReference akBed)
    Actor player = Game.GetPlayer()
    If target != player
        Return
    EndIf
    If Mode == WellRestedOnSleep
        Spell wellRested = Game.GetFormFromFile(0x05C528, "Fallout4.esm") as Spell
        If wellRested != None
            wellRested.Cast(player, player)
        EndIf
    ElseIf Mode == CureRadsOnSleep
        ; Radiation is damage to Rads (FO4's RadAway is RestoreRadsChem).
        ActorValue rads = Fallout4ActorValue(0x0002E1)
        If rads != None
            player.RestoreValue(rads, 1000000.0)
        EndIf
    EndIf
EndEvent

Function Grant(Int aiPerkID)
    Perk fo4Perk = Game.GetFormFromFile(aiPerkID, "Fallout4.esm") as Perk
    If fo4Perk != None && !target.HasPerk(fo4Perk)
        target.AddPerk(fo4Perk)
        granted = fo4Perk
    EndIf
EndFunction

ActorValue Function Fallout4ActorValue(Int aiFormID)
    Return Game.GetFormFromFile(aiFormID, "Fallout4.esm") as ActorValue
EndFunction
