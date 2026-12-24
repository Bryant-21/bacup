Event OnWorkshopObjectPlaced(ObjectReference akReference)
    RegisterSign(True)
EndEvent

Event OnPowerOn(ObjectReference akPowerGenerator)
    RegisterSign(True)
EndEvent

Event OnLoad()
    RegisterSign(False)
EndEvent

Event OnWorkshopObjectRepaired(ObjectReference akReference)
    RegisterSign(False)
EndEvent

Function RegisterSign(Bool placedOrPowered)
    W05_002P_Radical_QuestScript hunter = W05_MQ_002P_Radical as W05_002P_Radical_QuestScript
    If !hunter || !hunter.IsRunning() || hunter.IsCompleted() || hunter.IsStageDone(CompletedSectionStage) || hunter.IsStageDone(hunter.iFirstEncSpawnedStage)
        Return
    EndIf
    ObjectReference trackedSign = hunter.SpawnedSign.GetReference()
    If !placedOrPowered && trackedSign && trackedSign != Self && !trackedSign.IsDeleted() && !trackedSign.IsDisabled()
        Return
    EndIf
    If placedOrPowered || hunter.IsStageDone(400)
        hunter.TrackCampSign(Self)
    EndIf
    If placedOrPowered && !hunter.IsStageDone(270)
        hunter.SetStage(270)
    EndIf
    If placedOrPowered && !hunter.IsStageDone(400)
        hunter.SetStage(400)
    EndIf
EndFunction

Event OnWorkshopObjectDestroyed(ObjectReference akActionRef)
    W05_002P_Radical_QuestScript hunter = W05_MQ_002P_Radical as W05_002P_Radical_QuestScript
    If hunter && hunter.IsRunning() && hunter.IsStageDone(400) && !hunter.IsStageDone(hunter.iFirstEncSpawnedStage) && hunter.SpawnedSign.GetReference() == Self
        hunter.SpawnedSign.Clear()
        hunter.SetObjectiveDisplayed(375, True, True)
    EndIf
EndEvent
