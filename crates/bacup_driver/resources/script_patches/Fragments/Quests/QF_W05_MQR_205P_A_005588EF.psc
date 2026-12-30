Function Fragment_Stage_0100_Item_00()
    SetObjectiveDisplayed(100)
EndFunction

Function Fragment_Stage_0200_Item_00()
    Game.GetPlayer().SetValue(W05_MQR_LouFeralPromiseValue, 1.0)
    SetObjectiveCompleted(100)
    If !IsStageDone(9000)
        SetStage(9000)
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    SetObjectiveCompleted(100)
    If !IsStageDone(9000)
        SetStage(9000)
    EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
    Game.GetPlayer().SetValue(W05_MQR_LouFeralPromiseValue, 2.0)
    SetObjectiveCompleted(100)
    If !IsStageDone(9000)
        SetStage(9000)
    EndIf
EndFunction

Function Fragment_Stage_0500_Item_00()
    SetObjectiveDisplayed(500)
    ; Essential in his record, he could not be given the end he asks for.
    Actor louRef = Alias_Lou.GetActorReference()
    If louRef != None
        louRef.SetEssential(False)
    EndIf
EndFunction

Function Fragment_Stage_0600_Item_00()
    Game.GetPlayer().SetValue(W05_MQR_LouDeadValue, 1.0)
    SetObjectiveCompleted(500)
    If !IsStageDone(9000)
        SetStage(9000)
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    SetObjectiveCompleted(100)
    SetObjectiveCompleted(500)
    ; Nothing else closes a finished quest in FO4; left running it keeps holding its people.
    Stop()
EndFunction
