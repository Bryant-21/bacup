Function Fragment_Stage_0100_Item_00()
    UpdateCounter("PageCount", Game.GetPlayer().GetValue(JournalPagesAV))
    If !IsStageDone(200)
        SetObjectiveDisplayed(10)
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    SetObjectiveCompleted(10)
    If !IsStageDone(250)
        SetObjectiveDisplayed(20)
    EndIf
EndFunction

Function Fragment_Stage_0250_Item_00()
    SetObjectiveCompleted(20)
    If !IsStageDone(300)
        SetObjectiveDisplayed(30)
    EndIf
    If !IsStageDone(600)
        SetObjectiveDisplayed(40)
    EndIf
EndFunction

Function RecordPage(Int aiPage)
    Game.GetPlayer().SetValue(JournalPagesAV, aiPage as Float)
    UpdateCounter("PageCount", aiPage as Float)
EndFunction

Function UpdateCounter(String asName, Float afValue)
    B21:QuestVariables counters = (Self as Quest) as B21:QuestVariables
    If counters != None
        counters.SetVariable(asName, afValue)
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    RecordPage(1)
    SetObjectiveCompleted(30)
    SetObjectiveDisplayed(35)
EndFunction

Function Fragment_Stage_0400_Item_00()
    RecordPage(2)
EndFunction

Function Fragment_Stage_0500_Item_00()
    RecordPage(3)
EndFunction

Function Fragment_Stage_0600_Item_00()
    RecordPage(4)
    SetObjectiveCompleted(35)
    SetObjectiveCompleted(40)
    SetObjectiveDisplayed(50)
EndFunction

Function Fragment_Stage_0700_Item_00()
    SetObjectiveCompleted(50)
    SetObjectiveDisplayed(60)
    ObjectReference clownRef = Alias_Item_Clown.GetReference()
    If clownRef != None && clownRef.IsDisabled()
        clownRef.Enable()
    EndIf
EndFunction

Function Fragment_Stage_0800_Item_00()
    SetObjectiveCompleted(60)
    If !IsStageDone(900)
        SetObjectiveDisplayed(70)
    EndIf
EndFunction

Function Fragment_Stage_0900_Item_00()
    SetObjectiveCompleted(60)
    SetObjectiveCompleted(70)
    SetObjectiveDisplayed(80)
    Actor playerRef = Game.GetPlayer()
    If playerRef.GetItemCount(SDOW_Holotape) == 0
        playerRef.AddItem(SDOW_Holotape, 1, True)
        MessageHolotape.Show()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    SetObjectiveCompleted(80)
    SetStage(9000)
EndFunction

Function Fragment_Stage_9000_Item_00()
    ; Let the separate reward listener finish the preceding stage before shutdown.
    Utility.Wait(1.0)
    If Week4 != None && Week4.GetValue() >= 1.0 && MQ03 != None
        Actor playerRef = Game.GetPlayer()
        MQ03.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    Stop()
EndFunction
