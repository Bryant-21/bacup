Function Fragment_Stage_0100_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    If playerRef != None && CaseStatusAV != None
        playerRef.SetValue(CaseStatusAV, 1.0)
    EndIf
    SetObjectiveDisplayed(100, True)
    P01B_StockParkLetter()
EndFunction

Function P01B_StockParkLetter()
    ObjectReference bag = Alias_Container_BoPeepsBag.GetReference()
    Actor playerRef = Alias_Player.GetActorReference()
    If bag == None || P01b_Mini_Robot01_WolfLetterToPeep == None || Alias_BoPeepsJournal.GetReference() != None || IsStageDone(200)
        Return
    EndIf
    If bag.GetItemCount(P01b_Mini_Robot01_WolfLetterToPeep) > 0 || (playerRef != None && playerRef.GetItemCount(P01b_Mini_Robot01_WolfLetterToPeep) > 0)
        Return
    EndIf
    ObjectReference letter = bag.PlaceAtMe(P01b_Mini_Robot01_WolfLetterToPeep, 1, True)
    If letter != None
        Alias_BoPeepsJournal.ForceRefTo(letter)
        bag.AddItem(letter, 1, True)
    EndIf
EndFunction

Function P01B_UpdateClues(Int aiFirst, Int aiSecond, Int aiThird, Int aiRequired, Int aiObjective, ActorValue akCounter, String asCurrent, String asMax)
    Int count = 0
    If IsStageDone(aiFirst)
        count += 1
    EndIf
    If IsStageDone(aiSecond)
        count += 1
    EndIf
    If IsStageDone(aiThird)
        count += 1
    EndIf
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef != None && akCounter != None
        playerRef.SetValue(akCounter, count as Float)
    EndIf
    B21:QuestVariables variables = (Self as Quest) as B21:QuestVariables
    If variables != None
        variables.SetVariable(asCurrent, count as Float)
        variables.SetVariable(asMax, aiRequired as Float)
    EndIf
    If count >= aiRequired
        SetObjectiveCompleted(aiObjective, True)
    EndIf
EndFunction

Function P01B_UpdateParkClues()
    P01B_UpdateClues(151, 152, 200, MaxCluesLoc1, 110, P01B_Mini_Robot_CluesFoundLoc1, "CluesFoundLoc1", "MaxCluesLoc1")
EndFunction

Function P01B_UpdateSalClues()
    P01B_UpdateClues(251, 252, 300, MaxCluesLoc2, 310, P01B_Mini_Robot_CluesFoundLoc2, "CluesFoundLoc2", "MaxCluesLoc2")
EndFunction

Function Fragment_Stage_0150_Item_00()
    P01B_StockParkLetter()
    P01B_UpdateParkClues()
    SetObjectiveDisplayed(110, True)
    ObjectReference crimeNotes = Alias_CrimeSceneNotes.GetReference()
    If crimeNotes != None
        crimeNotes.Enable(False)
    EndIf
    ObjectReference boPeepNote = Alias_BoPeepBlacksheepNote.GetReference()
    If boPeepNote != None
        boPeepNote.Enable(False)
    EndIf
EndFunction

Function Fragment_Stage_0151_Item_00()
    P01B_UpdateParkClues()
EndFunction

Function Fragment_Stage_0152_Item_00()
    P01B_UpdateParkClues()
EndFunction

Function Fragment_Stage_0200_Item_00()
    P01B_UpdateParkClues()
    SetObjectiveCompleted(100, True)
    SetObjectiveDisplayed(300, True)
EndFunction

Function Fragment_Stage_0250_Item_00()
    P01B_UpdateSalClues()
    SetObjectiveDisplayed(310, True)
    ObjectReference wolfTape = Alias_Dispenser_WolfToBoPeepHolotape.GetReference()
    If wolfTape != None
        wolfTape.Enable(False)
    EndIf
    ObjectReference psychEval = Alias_Dispenser_CalvinPsychEval.GetReference()
    If psychEval != None
        psychEval.Enable(False)
    EndIf
EndFunction

Function Fragment_Stage_0251_Item_00()
    P01B_UpdateSalClues()
EndFunction

Function Fragment_Stage_0252_Item_00()
    P01B_UpdateSalClues()
EndFunction

Function Fragment_Stage_0300_Item_00()
    P01B_UpdateSalClues()
    SetObjectiveCompleted(300, True)
    SetObjectiveDisplayed(450, True)
EndFunction

Function Fragment_Stage_0350_Item_00()
    SetObjectiveCompleted(450, True)
    If !IsStageDone(9000)
        SetStage(9000)
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    Actor playerRef = Alias_Player.GetReference() as Actor
    SetObjectiveCompleted(100, True)
    SetObjectiveCompleted(300, True)
    SetObjectiveCompleted(450, True)
    CompleteQuest()
    If playerRef != None && CaseStatusAV != None
        playerRef.SetValue(CaseStatusAV, 3.0)
    EndIf
    ; The bound MasterQuest is CUT_P01B_Unsolved_MasterQuest and has no 8000/8010 stages.
    Quest activeMaster = Game.GetFormFromFile(0x0047F444, "SeventySix.esm") as Quest
    If activeMaster != None
        If IsObjectiveCompleted(110) && IsObjectiveCompleted(310)
            activeMaster.SetStage(8010)
        Else
            activeMaster.SetStage(8000)
        EndIf
    EndIf
    If playerRef != None && P01B_Lying_02_StartKeyword != None
        P01B_Lying_02_StartKeyword.SendStoryEventAndWait(None, playerRef)
    EndIf
EndFunction
