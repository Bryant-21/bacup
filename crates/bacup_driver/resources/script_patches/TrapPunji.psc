; Keep the FO76 perk-sensitive activation prompt while restoring the inherited
; physical-hit initialization that the child OnLoad otherwise replaces.
; @drop-member Actor.OnPerkAdded
; @drop-member Actor.OnPerkRemoved

Event OnLoad()
    parent.OnLoad()
    CheckForActivationTextOverride()
    StartTimer(1.0, WarnTimerNumber + 1)
EndEvent

Event OnUnload()
    CancelTimer(WarnTimerNumber + 1)
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID != WarnTimerNumber + 1
        parent.OnTimer(aiTimerID)
    ElseIf Is3DLoaded()
        CheckForActivationTextOverride()
        StartTimer(1.0, WarnTimerNumber + 1)
    EndIf
EndEvent

Event OnDestructionStageChanged(Int aiOldStage, Int aiCurrentStage)
    CheckForActivationTextOverride()
EndEvent

Bool Function HasDisarmPerks(Actor akActor)
    If akActor == None || RequiredDisarmPerks == None
        Return True
    EndIf

    Int perkIndex = 0
    While perkIndex < RequiredDisarmPerks.Length
        Perk requiredPerk = RequiredDisarmPerks[perkIndex]
        If requiredPerk != None && !akActor.HasPerk(requiredPerk)
            Return False
        EndIf
        perkIndex += 1
    EndWhile
    Return True
EndFunction

Function CheckForActivationTextOverride()
    Actor playerRef = Game.GetPlayer()
    If IsDestroyed() == False
        If NoDisarm
            BlockActivation(True, True)
        ElseIf HasDisarmPerks(playerRef)
            BlockActivation(False, False)
            SetActivateTextOverride(TrapMessageDisarm)
        Else
            BlockActivation(True, False)
        EndIf
    Else
        BlockActivation(False, False)
    EndIf
EndFunction
