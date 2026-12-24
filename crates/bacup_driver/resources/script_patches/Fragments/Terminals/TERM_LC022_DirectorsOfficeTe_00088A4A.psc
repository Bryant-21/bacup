Function Fragment_Terminal_01(ObjectReference akTerminalRef)
    MoMMasterQuestScript masterScript = MoMMaster as MoMMasterQuestScript
    If masterScript != None && masterScript.MoMQuestList.Length > 8
        Quest targetQuest = masterScript.MoMQuestList[8].MoMQuest
        If targetQuest != None && targetQuest.IsRunning() && targetQuest.IsStageDone(masterScript.CONST_MoM04_GainedAccessToHeadmistressOffice) && !targetQuest.IsStageDone(50)
            If !targetQuest.IsStageDone(masterScript.CONST_MoM04_ReadHeadmistressOfficeTerminal)
                targetQuest.SetStage(masterScript.CONST_MoM04_ReadHeadmistressOfficeTerminal)
            EndIf
            If !targetQuest.IsStageDone(masterScript.CONST_MoM04_FoundHeadmistressOfficeClue)
                targetQuest.SetStage(masterScript.CONST_MoM04_FoundHeadmistressOfficeClue)
            EndIf
        EndIf
    EndIf
EndFunction
