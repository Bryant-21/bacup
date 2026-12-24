Event OnQuestShutdown()
    ; These assaults have no RunOnStop stage. The aliases are already empty here.
    REScript encounter = (Self as Quest) as REScript
    If encounter != None
        RETriggerScript triggerScript = encounter.myTrigger
        If triggerScript != None && triggerScript.myQuest == Self
            triggerScript.ReArmTrigger()
        EndIf
    EndIf
EndEvent

Function CompleteAssistance(Bool raiders)
    RefCollectionAlias participants = CurrentPlayerParticipantsSettlers
    RefCollectionAlias completed = CurrentPlayerCompletedSettlers
    If raiders
        participants = CurrentPlayerParticipantsRaiders
        completed = CurrentPlayerCompletedRaiders
    EndIf
    Actor player = Game.GetPlayer()
    If participants != None && completed != None && participants.Find(player) >= 0
        If completed.Find(player) < 0
            completed.AddRef(player)
        EndIf
        participants.RemoveRef(player)
    EndIf
EndFunction
