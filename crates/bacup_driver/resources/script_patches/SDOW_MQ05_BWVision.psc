Event OnQuestInit()
    RegisterForRemoteEvent(HeadHunt, "OnStageSet")
EndEvent

Event Quest.OnStageSet(Quest akSender, Int auiStageID, Int auiItemID)
    If akSender == HeadHunt && auiStageID == 9000 && IsRunning() && IsStageDone(200) && !IsStageDone(300)
        StartTimer(PresentationDelay as Float, 1)
    EndIf
EndEvent

Event OnTimer(Int aiTimerID)
    If !IsRunning() || !IsStageDone(200) || IsStageDone(300)
        Return
    EndIf
    Actor playerRef = Game.GetPlayer()
    If aiTimerID == 1
        Actor target = Game.FindClosestReferenceOfTypeFromRef(SlasherActor, playerRef, fTargetDistance) as Actor
        If target == None || target.IsDead() || target.IsDisabled()
            Return
        EndIf
        SlasherAlias.ForceRefTo(target)
        SetObjectiveDisplayed(FindSlasherObjective, False)
        SetObjectiveDisplayed(DefeatSlasherObjective)
        If !playerRef.HasSpell(BlackAndWhiteVision) && playerRef.AddSpell(BlackAndWhiteVision, False)
            slasherReference = target
        EndIf
        StartTimer(SlasherTimer as Float, 2)
    ElseIf aiTimerID == 2
        ClearSlasher()
        SetObjectiveDisplayed(DefeatSlasherObjective, False)
        SetObjectiveDisplayed(FindSlasherObjective)
    EndIf
EndEvent

Function ClearSlasher()
    If slasherReference != None
        Game.GetPlayer().RemoveSpell(BlackAndWhiteVision)
        slasherReference = None
    EndIf
    ObjectReference target = SlasherAlias.GetReference()
    If target != None && target.GetBaseObject() == SlasherActor
        SlasherAlias.Clear()
    EndIf
EndFunction

Event OnQuestShutdown()
    UnregisterForRemoteEvent(HeadHunt, "OnStageSet")
    CancelTimer(1)
    CancelTimer(2)
    ClearSlasher()
EndEvent
