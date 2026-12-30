Function Fragment_Phase_01_End()
    W05_MQR_202P_QuestScript controller = GetOwningQuest() as W05_MQR_202P_QuestScript
    If controller != None
        controller.EnableRaRaEntryVent(controller.RaRaVent1050Enter)
        ; Ra-Ra's question about the power armor is offered until 1010 or 1020, ahead of every later talk.
        controller.SetStage(1020)
    EndIf
EndFunction
