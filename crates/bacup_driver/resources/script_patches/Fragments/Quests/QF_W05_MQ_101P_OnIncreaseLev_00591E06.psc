Function Fragment_Stage_0010_Item_00()
    Actor playerRef = Alias_currentPlayer.GetReference() as Actor
    If pW05_MQ_101P && pW05_MQ_101P.IsRunning()
        If pW05_MQ_101P.IsStageDone(13) && !pW05_MQ_101P.IsStageDone(15) && !pW05_MQ_101P.IsStageDone(100)
            pW05_MQ_101P.SetStage(15)
        EndIf
    ElseIf playerRef != None && W05_MQ_101P_QuestStartKeyword != None
        W05_MQ_101P_QuestStartKeyword.SendStoryEventAndWait(None, playerRef)
    EndIf
    Stop()
EndFunction
