Event OnQuestInit()
    myPlayer = Alias_Player.GetActorReference()
    chosenScenario = None
EndEvent

Function SelectScenario()
    If myPlayer == None
        myPlayer = Alias_Player.GetActorReference()
    EndIf
    If myPlayer == None || ScenarioData == None || ScenarioData.Length == 0
        Return
    EndIf

    Int scenarioIndex = Utility.RandomInt(0, ScenarioData.Length - 1)
    If ScenarioData.Length > 1 && XPD_Hub_CodeBlueScenarioID_Previous != None
        Int previousIndex = myPlayer.GetValue(XPD_Hub_CodeBlueScenarioID_Previous) as Int
        If scenarioIndex == previousIndex
            scenarioIndex = (scenarioIndex + 1) % ScenarioData.Length
        EndIf
    EndIf

    chosenScenario = ScenarioData[scenarioIndex]
    If XPD_Hub_CodeBlueScenarioID_AV != None
        myPlayer.SetValue(XPD_Hub_CodeBlueScenarioID_AV, chosenScenario.ID)
    EndIf
    If XPD_Hub_CodeBlueScenarioID_Previous != None
        myPlayer.SetValue(XPD_Hub_CodeBlueScenarioID_Previous, chosenScenario.ID)
    EndIf
    If Loc_Current != None && chosenScenario.ScenarioLoc != None
        Loc_Current.ForceLocationTo(chosenScenario.ScenarioLoc.GetLocation())
    EndIf
    If Terminal_Current != None && chosenScenario.Terminals != None && chosenScenario.Terminals.GetCount() > 0
        Terminal_Current.ForceRefTo(chosenScenario.Terminals.GetAt(0))
    EndIf
    If Container_RandomQuestContainer != None && chosenScenario.Containers != None && chosenScenario.Containers.GetCount() > 0
        Container_RandomQuestContainer.ForceRefTo(chosenScenario.Containers.GetAt(0))
    EndIf
EndFunction

; FO76's server put the records in the chosen container; taking them sets stage 210.
Function PlaceMedicalRecords()
    ObjectReference holder = Container_RandomQuestContainer.GetReference()
    If chosenScenario == None || chosenScenario.Corpse == None || holder == None
        Return
    EndIf
    ObjectReference records = holder.PlaceAtMe(XPD_CodeBlue_HospitalFieldGuide01, 1, True, True, False)
    chosenScenario.Corpse.ForceRefTo(records)
    records.EnableNoWait()
    holder.AddItem(records, 1, True)
EndFunction

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == 50
        SetObjectiveDisplayed(10)
    ElseIf auiStageID == 100
        SelectScenario()
    ElseIf auiStageID == 110
        If !IsStageDone(100)
            SetStage(100)
        EndIf
        SetObjectiveCompleted(10)
        SetObjectiveDisplayed(50)
    ElseIf auiStageID == 200 || auiStageID == 205
        SetObjectiveCompleted(50)
        SetObjectiveDisplayed(60)
        If chosenScenario != None && chosenScenario.RetrieveItemObjective >= 0
            SetObjectiveDisplayed(chosenScenario.RetrieveItemObjective)
        EndIf
        If auiStageID == 205
            PlaceMedicalRecords()
        EndIf
    ElseIf auiStageID == 210
        SetObjectiveCompleted(60)
        If chosenScenario != None && chosenScenario.RetrieveItemObjective >= 0
            SetObjectiveCompleted(chosenScenario.RetrieveItemObjective)
        EndIf
        ; The medics only take the records at stage 500.
        If !IsStageDone(500)
            SetStage(500)
        EndIf
    ElseIf auiStageID == 500
        SetObjectiveDisplayed(500)
    ElseIf auiStageID == 8000
        Stop()
    ElseIf auiStageID == 9000
        CompleteAllObjectives()
    ElseIf auiStageID == 10000
        Stop()
    EndIf
EndEvent
