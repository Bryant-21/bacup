Event OnRead()
    Form ritualPile = Game.GetFormFromFile(0x008F15E5, "SeventySix.esm")
    If LCPToCheck == None || LCPToCheck.GetValue() < 1.0
        MessageQuestUnavailable.Show()
    ElseIf PlayerIsBlockedFromNewInstance() || (ritualPile != None && Game.GetPlayer().GetItemCount(ritualPile) > 0)
        MessageQuestInProgress.Show()
    Else
        SendConfiguredStoryEvent(Game.GetPlayer())
    EndIf
EndEvent
