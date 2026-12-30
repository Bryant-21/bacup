Function Fragment_Stage_0100_Item_00()
    ObjectReference pipeRef = Alias_Pipe.GetReference()
    If pipeRef != None
        pipeRef.SetDestroyed(False)
        pipeRef.ClearDestruction()
        RegisterForHitEvent(pipeRef)
    EndIf
    SetObjectiveDisplayed(100, True, True)

    defaultquestencounterwavescript encounterWaves = (Self as Quest) as defaultquestencounterwavescript
    If encounterWaves != None
        encounterWaves.StartEncounterWave(0)
    EndIf
EndFunction

; Only the mirelurks may break the pipe: the crossfire around it alone wore it down in seconds.
Event OnHit(ObjectReference akTarget, ObjectReference akAggressor, Form akSource, Projectile akProjectile, Bool abPowerAttack, Bool abSneakAttack, Bool abBashAttack, Bool abHitBlocked, String asMaterialName)
    If !IsRunning() || IsStageDone(9000) || IsStageDone(9999)
        Return
    EndIf
    Keyword mirelurk = Game.GetFormFromFile(0x02CB71, "Fallout4.esm") as Keyword
    Actor attacker = akAggressor as Actor
    If akTarget != None && (attacker == None || !attacker.HasKeyword(mirelurk))
        akTarget.ClearDestruction()
    EndIf
    RegisterForHitEvent(akTarget)
EndEvent

Function Fragment_Stage_0200_Item_00()
    defaultquestencounterwavescript encounterWaves = (Self as Quest) as defaultquestencounterwavescript
    If encounterWaves != None
        encounterWaves.StartEncounterWave(1)
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    defaultquestencounterwavescript encounterWaves = (Self as Quest) as defaultquestencounterwavescript
    If encounterWaves != None
        encounterWaves.StartEncounterWave(2)
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    UnregisterForAllHitEvents()
    SetObjectiveCompleted(100, True)
    Stop()
EndFunction

Function Fragment_Stage_9999_Item_00()
    UnregisterForAllHitEvents()
    SetObjectiveFailed(100, True)
    Stop()
EndFunction
