Function Fragment_Stage_0001_Item_00()
    If !IsStageDone(10) && !IsCompleted()
        SetStage(10)
    EndIf
EndFunction

Function Fragment_Stage_0010_Item_00()
    ; TODO(recipes): FO76 teaches co_MoM_MistressOfMysteryOutfit at this stage (Server76 2026-10-09). Tales leaves quest-only recipes ungated today; teach them here once recipes are learn-gated.
    SetObjectiveDisplayed(10)
EndFunction

Function Fragment_Stage_0100_Item_00()
    SetObjectiveCompleted(10)
    CompleteQuest()
    ; B21:QuestRewards supplies the outfit through list 52EE09.
    Utility.Wait(1.0)
    Stop()
EndFunction

Function Fragment_Stage_0255_Item_00()
    If IsObjectiveDisplayed(10) && !IsObjectiveCompleted(10)
        SetObjectiveDisplayed(10, False)
    EndIf
EndFunction
