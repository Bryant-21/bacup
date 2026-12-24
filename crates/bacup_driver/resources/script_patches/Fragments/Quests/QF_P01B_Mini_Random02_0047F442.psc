Function PublishClueCount(String asLocation, Int aiFound, Int aiMax)
    B21:QuestVariables display = (Self as Quest) as B21:QuestVariables
    If display != None
        display.SetVariable("MaxCluesLoc" + asLocation, aiMax as Float)
        display.SetVariable("CluesFoundLoc" + asLocation, aiFound as Float)
    EndIf
EndFunction

Function Fragment_Stage_0011_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && P01B_Mini_Random02_CluesFoundLoc1 != None
        Int clueCount = 0
        If IsStageDone(11)
            clueCount += 1
        EndIf
        If IsStageDone(12)
            clueCount += 1
        EndIf
        If IsStageDone(13)
            clueCount += 1
        EndIf
        If IsStageDone(14)
            clueCount += 1
        EndIf
        playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc1, clueCount as Float)
        PublishClueCount("1", clueCount, MaxCluesLoc1)
        If clueCount >= MaxCluesLoc1 && !IsStageDone(300)
            SetStage(300)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0012_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && P01B_Mini_Random02_CluesFoundLoc1 != None
        Int clueCount = 0
        If IsStageDone(11)
            clueCount += 1
        EndIf
        If IsStageDone(12)
            clueCount += 1
        EndIf
        If IsStageDone(13)
            clueCount += 1
        EndIf
        If IsStageDone(14)
            clueCount += 1
        EndIf
        playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc1, clueCount as Float)
        PublishClueCount("1", clueCount, MaxCluesLoc1)
        If clueCount >= MaxCluesLoc1 && !IsStageDone(300)
            SetStage(300)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0013_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && P01B_Mini_Random02_CluesFoundLoc1 != None
        Int clueCount = 0
        If IsStageDone(11)
            clueCount += 1
        EndIf
        If IsStageDone(12)
            clueCount += 1
        EndIf
        If IsStageDone(13)
            clueCount += 1
        EndIf
        If IsStageDone(14)
            clueCount += 1
        EndIf
        playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc1, clueCount as Float)
        PublishClueCount("1", clueCount, MaxCluesLoc1)
        If clueCount >= MaxCluesLoc1 && !IsStageDone(300)
            SetStage(300)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0014_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && P01B_Mini_Random02_CluesFoundLoc1 != None
        Int clueCount = 0
        If IsStageDone(11)
            clueCount += 1
        EndIf
        If IsStageDone(12)
            clueCount += 1
        EndIf
        If IsStageDone(13)
            clueCount += 1
        EndIf
        If IsStageDone(14)
            clueCount += 1
        EndIf
        playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc1, clueCount as Float)
        PublishClueCount("1", clueCount, MaxCluesLoc1)
        If clueCount >= MaxCluesLoc1 && !IsStageDone(300)
            SetStage(300)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0020_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && P01B_Mini_Random02_CluesFoundLoc2 != None
        Int clueCount = 0
        If IsStageDone(20)
            clueCount += 1
        EndIf
        If IsStageDone(21)
            clueCount += 1
        EndIf
        playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc2, clueCount as Float)
        PublishClueCount("2", clueCount, MaxCluesLoc2)
        If clueCount >= MaxCluesLoc2 && !IsStageDone(400)
            SetStage(400)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0021_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && P01B_Mini_Random02_CluesFoundLoc2 != None
        Int clueCount = 0
        If IsStageDone(20)
            clueCount += 1
        EndIf
        If IsStageDone(21)
            clueCount += 1
        EndIf
        playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc2, clueCount as Float)
        PublishClueCount("2", clueCount, MaxCluesLoc2)
        If clueCount >= MaxCluesLoc2 && !IsStageDone(400)
            SetStage(400)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0040_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && P01B_Mini_Random02_CluesFoundLoc3 != None
        Int clueCount = 0
        If IsStageDone(31)
            clueCount += 1
        EndIf
        If IsStageDone(32)
            clueCount += 1
        EndIf
        If IsStageDone(33)
            clueCount += 1
        EndIf
        If IsStageDone(40)
            clueCount += 1
        EndIf
        If IsStageDone(41)
            clueCount += 1
        EndIf
        If IsStageDone(42)
            clueCount += 1
        EndIf
        If IsStageDone(43)
            clueCount += 1
        EndIf
        playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc3, clueCount as Float)
        PublishClueCount("3", clueCount, MaxCluesLoc3)
        If clueCount >= MaxCluesLoc3 && !IsStageDone(750)
            SetStage(750)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0041_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && P01B_Mini_Random02_CluesFoundLoc3 != None
        Int clueCount = 0
        If IsStageDone(31)
            clueCount += 1
        EndIf
        If IsStageDone(32)
            clueCount += 1
        EndIf
        If IsStageDone(33)
            clueCount += 1
        EndIf
        If IsStageDone(40)
            clueCount += 1
        EndIf
        If IsStageDone(41)
            clueCount += 1
        EndIf
        If IsStageDone(42)
            clueCount += 1
        EndIf
        If IsStageDone(43)
            clueCount += 1
        EndIf
        playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc3, clueCount as Float)
        PublishClueCount("3", clueCount, MaxCluesLoc3)
        If clueCount >= MaxCluesLoc3 && !IsStageDone(750)
            SetStage(750)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0042_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && P01B_Mini_Random02_CluesFoundLoc3 != None
        Int clueCount = 0
        If IsStageDone(31)
            clueCount += 1
        EndIf
        If IsStageDone(32)
            clueCount += 1
        EndIf
        If IsStageDone(33)
            clueCount += 1
        EndIf
        If IsStageDone(40)
            clueCount += 1
        EndIf
        If IsStageDone(41)
            clueCount += 1
        EndIf
        If IsStageDone(42)
            clueCount += 1
        EndIf
        If IsStageDone(43)
            clueCount += 1
        EndIf
        playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc3, clueCount as Float)
        PublishClueCount("3", clueCount, MaxCluesLoc3)
        If clueCount >= MaxCluesLoc3 && !IsStageDone(750)
            SetStage(750)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0043_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && P01B_Mini_Random02_CluesFoundLoc3 != None
        Int clueCount = 0
        If IsStageDone(31)
            clueCount += 1
        EndIf
        If IsStageDone(32)
            clueCount += 1
        EndIf
        If IsStageDone(33)
            clueCount += 1
        EndIf
        If IsStageDone(40)
            clueCount += 1
        EndIf
        If IsStageDone(41)
            clueCount += 1
        EndIf
        If IsStageDone(42)
            clueCount += 1
        EndIf
        If IsStageDone(43)
            clueCount += 1
        EndIf
        playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc3, clueCount as Float)
        PublishClueCount("3", clueCount, MaxCluesLoc3)
        If clueCount >= MaxCluesLoc3 && !IsStageDone(750)
            SetStage(750)
        EndIf
    EndIf
    If !IsStageDone(750)
        SetStage(750)
    EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None
        If CaseStatusAV != None
            playerRef.SetValue(CaseStatusAV, 1.0)
        EndIf
        If P01B_Mini_Random02_CluesFound != None
            playerRef.SetValue(P01B_Mini_Random02_CluesFound, 0.0)
        EndIf
        If P01B_Mini_Random02_CluesFoundLoc1 != None
            playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc1, 0.0)
        EndIf
        If P01B_Mini_Random02_CluesFoundLoc2 != None
            playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc2, 0.0)
        EndIf
        If P01B_Mini_Random02_CluesFoundLoc3 != None
            playerRef.SetValue(P01B_Mini_Random02_CluesFoundLoc3, 0.0)
        EndIf
    EndIf
    PublishClueCount("1", 0, MaxCluesLoc1)
    PublishClueCount("2", 0, MaxCluesLoc2)
    PublishClueCount("3", 0, MaxCluesLoc3)
    SetObjectiveDisplayed(100, True)
EndFunction

Function Fragment_Stage_0300_Item_00()
    SetObjectiveCompleted(100, True)
    SetObjectiveDisplayed(300, True)
EndFunction

Function Fragment_Stage_0400_Item_00()
    SetObjectiveCompleted(300, True)
    SetObjectiveDisplayed(400, True)
EndFunction

Function Fragment_Stage_0500_Item_00()
    Actor animalRef = Alias_SonOfFluffy.GetReference() as Actor
    Actor playerRef = Alias_Player.GetReference() as Actor
    SetObjectiveCompleted(400, True)
    SetObjectiveDisplayed(500, True)
    If animalRef != None
        animalRef.Enable(False)
        If playerRef != None && !animalRef.IsDead()
            animalRef.StartCombat(playerRef)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0600_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && CaseStatusAV != None
        playerRef.SetValue(CaseStatusAV, 2.0)
    EndIf
EndFunction

Function Fragment_Stage_0700_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && CaseStatusAV != None
        playerRef.SetValue(CaseStatusAV, 2.0)
    EndIf
EndFunction

Function Fragment_Stage_0750_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    SetObjectiveCompleted(500, True)
    If playerRef != None && CaseStatusAV != None
        playerRef.SetValue(CaseStatusAV, 2.0)
    EndIf
    If !IsStageDone(8999)
        SetStage(8999)
    EndIf
EndFunction

Function Fragment_Stage_8999_Item_00()
    If !IsStageDone(9000)
        SetStage(9000)
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    SetObjectiveCompleted(100, True)
    SetObjectiveCompleted(300, True)
    SetObjectiveCompleted(400, True)
    SetObjectiveCompleted(500, True)
    CompleteQuest()
    If playerRef != None && CaseStatusAV != None
        playerRef.SetValue(CaseStatusAV, 3.0)
    EndIf
    If MasterQuest != None
        If IsStageDone(31) && IsStageDone(32) && IsStageDone(33) && IsStageDone(40) && IsStageDone(41) && IsStageDone(42) && IsStageDone(43)
            MasterQuest.SetStage(3010)
        Else
            MasterQuest.SetStage(3000)
        EndIf
    EndIf
EndFunction
