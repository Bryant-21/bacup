Function Fragment_Terminal_02(ObjectReference akTerminalRef)
    MoMMasterQuestScript masterScript = MoMMaster as MoMMasterQuestScript
    If masterScript != None && masterScript.MoMQuestList.Length > 6
        Quest targetQuest = masterScript.MoMQuestList[6].MoMQuest
        Int stage = masterScript.CONST_MoM02C_FailedToExtractData
        If targetQuest != None && targetQuest.IsRunning() && targetQuest.IsStageDone(40) && !targetQuest.IsStageDone(52) && !targetQuest.IsStageDone(stage)
            targetQuest.SetStage(stage)
        EndIf
    EndIf
EndFunction
