Function Fragment_Stage_0001_Item_00()
    SetStage(200)
EndFunction

Function Fragment_Stage_0004_Item_00()
    If !IsStageDone(5)
        SetStage(5)
    EndIf
EndFunction

Function Fragment_Stage_0005_Item_00()
    SetObjectiveDisplayed(5, True)
EndFunction

Function Fragment_Stage_0010_Item_00()
    SetObjectiveCompleted(5, True)
    SetObjectiveDisplayed(10, True)
EndFunction

Function MTR05_GiveOnce(Form akItem)
    Actor playerRef = Game.GetPlayer()
    If akItem != None && playerRef.GetItemCount(akItem) == 0
        playerRef.AddItem(akItem, 1, True)
    EndIf
EndFunction

Function MTR05_CompleteIfShown(Int aiObjective)
    If IsObjectiveDisplayed(aiObjective)
        SetObjectiveCompleted(aiObjective, True)
    EndIf
EndFunction

; Penny's terminal is where the player learns the HR password; the hiring system's
; greeting only starts the intro scene (-> 50) for a player carrying the key.
Function Fragment_Stage_0020_Item_00()
    MTR05_CompleteIfShown(5)
    SetObjectiveCompleted(10, True)
    SetObjectiveDisplayed(25, True)
    MTR05_GiveOnce(MTR05_HRPassword)
EndFunction

Function Fragment_Stage_0030_Item_00()
    SetObjectiveCompleted(25, True)
    SetObjectiveDisplayed(30, True)
EndFunction

Function Fragment_Stage_0050_Item_00()
    MTR05_CompleteIfShown(25)
    MTR05_CompleteIfShown(30)
    If !IsStageDone(60) && !IsStageDone(100)
        SetObjectiveDisplayed(50, True)
    EndIf
    If !IsStageDone(70) && !IsStageDone(100)
        SetObjectiveDisplayed(55, True)
        SetObjectiveDisplayed(57, True)
    EndIf
EndFunction

Function Fragment_Stage_0053_Item_00()
    MTR05_CompleteIfShown(50)
    SetObjectiveDisplayed(53, True)
EndFunction

Function Fragment_Stage_0055_Item_00()
    SetObjectiveCompleted(57, True)
    SetObjectiveDisplayed(59, True)
EndFunction

Function Fragment_Stage_0057_Item_00()
    SetObjectiveCompleted(57, True)
    SetObjectiveCompleted(59, True)
EndFunction

Function Fragment_Stage_0060_Item_00()
    If IsStageDone(100)
        Return
    EndIf
    ; The archive printers are inert, so the stage hands over the resume the receptacle takes.
    MTR05_GiveOnce(MTR05_Resume01)
    Alias_PlayerAcquiredResume.ForceRefTo(Game.GetPlayer())
    MTR05_CompleteIfShown(50)
    MTR05_CompleteIfShown(53)
    SetObjectiveDisplayed(60, True)
EndFunction

Function Fragment_Stage_0070_Item_00()
    If IsStageDone(100)
        Return
    EndIf
    ; Hiring greeting 068146 checks the keyword carried by the exam alias.
    Alias_PlayerPassedExam.ForceRefTo(Game.GetPlayer())
    MTR05_CompleteIfShown(55)
    MTR05_CompleteIfShown(57)
    MTR05_CompleteIfShown(59)
    SetObjectiveDisplayed(70, True)
EndFunction

Function Fragment_Stage_0090_Item_00()
    MTR05_CompleteIfShown(60)
    ; The exam greeting excludes a submitted resume. The credentials scene has no stage write.
    If !IsStageDone(100)
        MTR05_Mother_0100_CredentialsIssued.Start()
        SetStage(100)
    EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
    Alias_PlayerAcquiredCredentials.ForceRefTo(Game.GetPlayer())
    MTR05_CompleteIfShown(25)
    MTR05_CompleteIfShown(30)
    If !IsStageDone(90)
        MTR05_CompleteIfShown(70)
    EndIf
    SetObjectiveDisplayed(50, False)
    SetObjectiveDisplayed(53, False)
    SetObjectiveDisplayed(55, False)
    SetObjectiveDisplayed(57, False)
    SetObjectiveDisplayed(59, False)
    SetObjectiveDisplayed(60, False)
    SetObjectiveDisplayed(70, False)
    SetObjectiveDisplayed(100, True)
EndFunction

Function Fragment_Stage_0150_Item_00()
    MTR05_GiveOnce(MTR05_SeniorExecID)
    Actor playerRef = Game.GetPlayer()
    Alias_PlayerIsExec.ForceRefTo(playerRef)
    SetObjectiveCompleted(100, True)
    SetObjectiveDisplayed(150, True)
    If MTR05_MidQuestRewardOnce != None && playerRef.GetValue(MTR05_MidQuestRewardOnce) == 0.0 && !IsStageDone(151)
        If MTR05_SeniorExecID != None && playerRef.GetItemCount(MTR05_SeniorExecID) > 0 && SetStage(151)
            playerRef.SetValue(MTR05_MidQuestRewardOnce, 1.0)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    SetObjectiveCompleted(150, True)
    SetObjectiveDisplayed(200, True)
EndFunction

Function Fragment_Stage_0210_Item_00()
    SetObjectiveCompleted(200, True)
    SetObjectiveDisplayed(210, True)
    MTR05_RegisterBeaconKeypad()
EndFunction

; MTR05_RnDKeypadScript (the FO76 keypad that issued the beacon and set 240 through
; MTR05QuestScript.BeaconIssued) lost its binding on the keypad furniture in conversion.
; Once the code terminal has revealed the requisition code, using the keypad issues it.
Function MTR05_RegisterBeaconKeypad()
    ReferenceAlias keypadAlias = GetAlias(50) as ReferenceAlias
    ObjectReference keypadRef
    If keypadAlias
        keypadRef = keypadAlias.GetReference()
    EndIf
    If keypadRef
        RegisterForRemoteEvent(keypadRef, "OnActivate")
    EndIf
EndFunction

Event ObjectReference.OnActivate(ObjectReference akSender, ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer() || !IsStageDone(210) || IsStageDone(240)
        Return
    EndIf
    MTR05QuestScript questScript = (Self as Quest) as MTR05QuestScript
    If questScript
        questScript.BeaconIssued()
    Else
        SetStage(240)
    EndIf
EndEvent

Function Fragment_Stage_0240_Item_00()
    SetObjectiveCompleted(210, True)
    SetObjectiveDisplayed(240, True)
    ; PlayerAcquiredBeacon carries MTR05_Main_PlayerAcquiredBeaconKeyword, the gate on laser grid 33C525.
    Alias_PlayerAcquiredBeacon.ForceRefTo(Game.GetPlayer())
EndFunction

Function Fragment_Stage_0250_Item_00()
    SetObjectiveCompleted(240, True)
    SetObjectiveDisplayed(250, True)
EndFunction

Function Fragment_Stage_0300_Item_00()
    SetObjectiveCompleted(250, True)
    MTR05_Mother_0300_BeaconDeposited.Start()
    ; No line of that scene carries a stage; FO76's server sent the Motherlode's answer once it was over.
    Int waited = 0
    Utility.Wait(2.0)
    While MTR05_Mother_0300_BeaconDeposited.IsPlaying() && waited < 90
        Utility.Wait(1.0)
        waited += 1
    EndWhile
    If !IsStageDone(305)
        SetStage(305)
    EndIf
EndFunction

Function Fragment_Stage_0305_Item_00()
    If IsStageDone(306)
        If !IsStageDone(307)
            SetStage(307)
        EndIf
    Else
        SetStage(306)
    EndIf
EndFunction

Function Fragment_Stage_0306_Item_00()
    MTR05_Mother_0306_MotherlodeRevealScene.Start()
    ; The line that opens the reward is spoken by the drill, and a scene spoken by an object can end without it.
    Int waited = 0
    Utility.Wait(2.0)
    While MTR05_Mother_0306_MotherlodeRevealScene.IsPlaying() && waited < 90
        Utility.Wait(1.0)
        waited += 1
    EndWhile
    If !IsStageDone(308)
        SetStage(308)
    EndIf
EndFunction

Function Fragment_Stage_0307_Item_00()
    MTR05_Mother_0307_MotherlodeRevealAltScene.Start()
    Int waited = 0
    Utility.Wait(2.0)
    While MTR05_Mother_0307_MotherlodeRevealAltScene.IsPlaying() && waited < 90
        Utility.Wait(1.0)
        waited += 1
    EndWhile
    If !IsStageDone(310)
        SetStage(310)
    EndIf
EndFunction

Function Fragment_Stage_0308_Item_00()
    If !IsStageDone(310)
        SetStage(310)
    EndIf
EndFunction

Function Fragment_Stage_0310_Item_00()
    SetObjectiveDisplayed(310, True)
EndFunction

Function Fragment_Stage_0500_Item_00()
    SetObjectiveCompleted(310, True)
    If !IsStageDone(510)
        SetStage(510)
    EndIf
EndFunction

Function Fragment_Stage_0510_Item_00()
    Stop()
EndFunction

Function Fragment_Stage_0999_Item_00()
EndFunction
