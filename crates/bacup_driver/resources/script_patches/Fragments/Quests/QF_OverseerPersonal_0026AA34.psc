Function Fragment_Stage_0010_Item_00()
    RecordJournalStep(10, OverseerPersonal_Holotape01PickedUp)
EndFunction

Function Fragment_Stage_0015_Item_00()
    RecordJournalStep(15, OverseerPersonal_Holotape01Played)
EndFunction

Function Fragment_Stage_0020_Item_00()
    RecordJournalStep(20, OverseerPersonal_Holotape02PickedUp)
EndFunction

Function Fragment_Stage_0025_Item_00()
    RecordJournalStep(25, OverseerPersonal_Holotape02Played)
EndFunction

Function Fragment_Stage_0030_Item_00()
    RecordJournalStep(30, OverseerPersonal_Holotape03PickedUp)
EndFunction

Function Fragment_Stage_0035_Item_00()
    RecordJournalStep(35, OverseerPersonal_Holotape03Played)
EndFunction

Function Fragment_Stage_0040_Item_00()
    RecordJournalStep(40, OverseerPersonal_Holotape04PickedUp)
EndFunction

Function Fragment_Stage_0045_Item_00()
    RecordJournalStep(45, OverseerPersonal_Holotape04Played)
EndFunction

Function Fragment_Stage_0050_Item_00()
    RecordJournalStep(50, OverseerPersonal_Holotape05PickedUp)
EndFunction

Function Fragment_Stage_0055_Item_00()
    RecordJournalStep(55, OverseerPersonal_Holotape05Played)
EndFunction

Function Fragment_Stage_0060_Item_00()
    RecordJournalStep(60, OverseerPersonal_Holotape06PickedUp)
EndFunction

Function Fragment_Stage_0065_Item_00()
    RecordJournalStep(65)
EndFunction

Function Fragment_Stage_0067_Item_00()
    RecordJournalStep(67)
EndFunction

Function RecordJournalStep(Int stageID, ActorValue progressValue = None)
    Actor playerRef = Alias_currentPlayer.GetActorReference()
    If playerRef != None && progressValue != None
        playerRef.SetValue(progressValue, 1.0)
    EndIf
    If stageID != 10 && IsObjectiveDisplayed(stageID) && !IsObjectiveCompleted(stageID)
        SetObjectiveCompleted(stageID, True)
    EndIf
    OverseerPersonal_PlayerScript controller = Alias_currentPlayer as OverseerPersonal_PlayerScript
    If controller != None
        controller.RefreshJournal()
    EndIf
EndFunction

Function Fragment_Stage_0070_Item_00()
    If IsObjectiveDisplayed(67) && !IsObjectiveCompleted(67)
        SetObjectiveCompleted(67, True)
    EndIf
    If !IsObjectiveDisplayed(70) && !IsStageDone(100)
        SetObjectiveDisplayed(70)
    EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
    SetObjectiveCompleted(70)
EndFunction
