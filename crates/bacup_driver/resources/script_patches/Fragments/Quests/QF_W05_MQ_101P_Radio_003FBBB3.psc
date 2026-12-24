Function Fragment_Stage_0020_Item_00()
    If !W05_MQ_101P || W05_MQ_101P.IsCompleted()
        Return
    EndIf
    If !W05_MQ_101P.IsRunning()
        B21:QuestStartKeyword route = W05_MQ_101P as B21:QuestStartKeyword
        If !route || !route.SendStartEvent(None, Game.GetPlayer())
            Return
        EndIf
    EndIf
    If !W05_MQ_101P.IsStageDone(20)
        W05_MQ_101P.SetStage(20)
    EndIf
EndFunction
