Function Fragment_Stage_0100_Item_00()
    SetObjectiveDisplayed(100, True)
EndFunction

Function Fragment_Stage_1000_Item_00()
    SetObjectiveCompleted(100, True)
    CompleteQuest()
    ; B21:QuestRewards handles the same stage before shutdown.
    Utility.Wait(1.0)
    Stop()
EndFunction
