Function Fragment_Stage_0100_Item_00()
    SetObjectiveDisplayed(100, True, True)
EndFunction

Function Fragment_Stage_0200_Item_00()
    SetObjectiveCompleted(100, True)
    SetObjectiveDisplayed(200, True, True)
EndFunction

Function Fragment_Stage_0300_Item_00()
    SetObjectiveCompleted(200, True)
    If !IsStageDone(400)
        SetObjectiveDisplayed(300, True, True)
        StartTracker()
    EndIf
EndFunction

; The stolen item sits in the thief's bag and has no place of its own, so the station follows the thief.
Function StartTracker()
    If Alias_Thief != None && W05_Daily_F01_Radio != None && !W05_Daily_F01_Radio.IsRunning() && W05_Daily_F01_Radio_StartKeyword != None
        W05_Daily_F01_Radio_StartKeyword.SendStoryEvent(None, Alias_Thief.GetReference())
    EndIf
EndFunction

Function StopTracker()
    If W05_Daily_F01_Radio != None && W05_Daily_F01_Radio.IsRunning()
        W05_Daily_F01_Radio.SetStage(1000)
    EndIf
EndFunction

Function Fragment_Stage_0310_Item_00()
    Actor thief = None
    If Alias_Thief != None
        thief = Alias_Thief.GetActorReference()
    EndIf
    If thief != None && !thief.IsDead()
        SetObjectiveDisplayed(310, True, True)
    Else
        SetObjectiveDisplayed(310, False)
    EndIf
EndFunction

Function Fragment_Stage_0320_Item_00()
    SetObjectiveCompleted(310, True)
    SetObjectiveCompleted(300, True)
    SetStage(9998)
EndFunction

Function Fragment_Stage_0400_Item_00()
    SetObjectiveCompleted(200, True)
    SetObjectiveCompleted(300, True)
    SetObjectiveDisplayed(400, True, True)
    StopTracker()
EndFunction

Function Fragment_Stage_9900_Item_00()
    SetObjectiveDisplayed(100, False)
    SetObjectiveDisplayed(200, False)
    SetObjectiveDisplayed(300, False)
    SetObjectiveDisplayed(310, False)
    SetObjectiveDisplayed(400, False)
    SetStage(9999)
EndFunction

; Caps and scrip for 9995/9998 are paid by the converter-attached
; B21:QuestRewards / B21:CurrencyQuestRewards rows; only reputation is local.
Function Fragment_Stage_9990_Item_00()
    Actor player = None
    If Alias_Player != None
        player = Alias_Player.GetActorReference()
    EndIf
    If player != None && Reputation_AV_Foundation != None && Rep_Mod_DailyS_Add != None
        player.ModValue(Reputation_AV_Foundation, Rep_Mod_DailyS_Add.GetValue())
    EndIf
    SetStage(9995)
EndFunction

Function Fragment_Stage_9992_Item_00()
    Actor player = None
    If Alias_Player != None
        player = Alias_Player.GetActorReference()
    EndIf
    If player != None && Reputation_AV_Foundation != None && W05_Daily_Foundation01_DonationRepValue != None
        player.ModValue(Reputation_AV_Foundation, W05_Daily_Foundation01_DonationRepValue.GetValue())
    EndIf
    SetStage(9995)
EndFunction

Function Fragment_Stage_9995_Item_00()
    SetObjectiveCompleted(400, True)
    SetObjectiveDisplayed(310, False)
    SetStage(9999)
EndFunction

Function Fragment_Stage_9998_Item_00()
    Actor player = None
    If Alias_Player != None
        player = Alias_Player.GetActorReference()
    EndIf
    If player != None
        If Reputation_AV_Crater != None && Rep_Mod_Add_Small != None
            player.ModValue(Reputation_AV_Crater, Rep_Mod_Add_Small.GetValue())
        EndIf
        If Reputation_AV_Foundation != None && Rep_Mod_Subtract_Small != None
            player.ModValue(Reputation_AV_Foundation, Rep_Mod_Subtract_Small.GetValue())
        EndIf
    EndIf
    SetObjectiveDisplayed(100, False)
    SetObjectiveDisplayed(200, False)
    SetObjectiveDisplayed(300, False)
    SetObjectiveDisplayed(310, False)
    SetObjectiveDisplayed(400, False)
    SetStage(9999)
EndFunction

Function Fragment_Stage_9999_Item_00()
    StopTracker()
    Stop()
EndFunction
