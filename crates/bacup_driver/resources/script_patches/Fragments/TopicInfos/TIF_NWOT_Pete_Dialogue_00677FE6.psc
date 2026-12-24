Function Fragment_End(ObjectReference akSpeakerRef)
    NWOT_Pete_DialogueScript dialogueQuest = GetOwningQuest() as NWOT_Pete_DialogueScript
    If dialogueQuest == None || dialogueQuest.BeginQuestStage <= 0
        Return
    EndIf
    Quest investigation = dialogueQuest.NWOT_Beneath
    If investigation == None || investigation.IsCompleted()
        Return
    EndIf
    If !investigation.IsRunning()
        B21:QuestStartKeyword startRoute = investigation as B21:QuestStartKeyword
        If startRoute == None || !startRoute.SendStartEvent(None, Game.GetPlayer())
            Return
        EndIf
    EndIf
    If !investigation.IsStageDone(dialogueQuest.BeginQuestStage)
        investigation.SetStage(dialogueQuest.BeginQuestStage)
    EndIf
EndFunction
