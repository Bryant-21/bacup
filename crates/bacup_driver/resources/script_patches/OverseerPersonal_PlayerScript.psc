Event OnAliasInit()
    InitializePlayerAlias()
    ReconcilePlayerState()
EndEvent

Event OnPlayerLoadGame()
    InitializePlayerAlias()
    ReconcilePlayerState()
EndEvent

Function InitializePlayerAlias()
    myPlayer = GetReference() as Actor
    myQuest = GetOwningQuest()
    If OverseerPersonal_HolotapesList != None
        AddInventoryEventFilter(OverseerPersonal_HolotapesList)
    EndIf
    If OverseerPersonalMineKeycard != None
        AddInventoryEventFilter(OverseerPersonalMineKeycard)
    EndIf
EndFunction

Function ReconcilePlayerState()
    If myPlayer == None || myQuest == None
        Return
    EndIf
    PrepareExistingQuestObject(OverseerPersonal_01_VTecAgHolotape, QuestObject01_VTecAg)
    PrepareExistingQuestObject(OverseerPersonal_02_FamilyHolotape, QuestObject02_Family)
    PrepareExistingQuestObject(OverseerPersonal_03_HighSchoolHolotape, QuestObject03_HighSchool)
    PrepareExistingQuestObject(OverseerPersonal_04_UniversityHolotape, QuestObject04_University)
    PrepareExistingQuestObject(OverseerPersonal_05_HouseHolotape, QuestObject05_House)
    PrepareExistingQuestObject(OverseerPersonal_06_MineHolotape, QuestObject06_Mine)

    SetStageForOwnedForm(OverseerPersonal_01_VTecAgHolotape, 10)
    SetStageForOwnedForm(OverseerPersonal_02_FamilyHolotape, 20)
    SetStageForOwnedForm(OverseerPersonal_03_HighSchoolHolotape, 30)
    SetStageForOwnedForm(OverseerPersonal_04_UniversityHolotape, 40)
    SetStageForOwnedForm(OverseerPersonal_05_HouseHolotape, 50)
    SetStageForOwnedForm(OverseerPersonal_06_MineHolotape, 60)
    SetStageForOwnedForm(OverseerPersonalMineKeycard, 67)

    RefreshJournal()
    ReconcileHolotapePlayRegistrations()
EndFunction

Function RefreshJournal()
    If myPlayer == None || myQuest == None || myQuest.IsStageDone(100)
        Return
    EndIf
    Int nextObjective = 70
    If !myQuest.IsStageDone(70)
        If !myQuest.IsStageDone(67)
            nextObjective = 67
        EndIf
        ; Every stage from 10 through 60 requires Entry 6's access value to be zero.
        ; Stage 65 remembers early playback without blocking the remaining journals.
        If myPlayer.GetValue(OverseerPersonal_Holotape06Played) < 1.0
            Int entry = 10
            While entry <= 60 && myQuest.IsStageDone(entry + 5)
                entry += 10
            EndWhile
            If entry > 60
                myPlayer.SetValue(OverseerPersonal_Holotape06Played, 1.0)
            ElseIf myQuest.IsStageDone(entry)
                nextObjective = entry + 5
            ElseIf entry > 10
                nextObjective = entry
            Else
                Return
            EndIf
        EndIf
    EndIf
    If !myQuest.IsObjectiveDisplayed(nextObjective) && !myQuest.IsObjectiveCompleted(nextObjective)
        myQuest.SetObjectiveDisplayed(nextObjective)
    EndIf
    If nextObjective == 70
        ReconcileBasement(myPlayer.GetCurrentLocation())
    EndIf
EndFunction

Event OnItemAdded(Form akBaseItem, int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
    If myQuest == None || aiItemCount <= 0
        Return
    EndIf

    If akBaseItem == OverseerPersonal_01_VTecAgHolotape
        FillQuestObjectAlias(QuestObject01_VTecAg, akItemReference)
        SetStageOnce(10)
    ElseIf akBaseItem == OverseerPersonal_02_FamilyHolotape
        FillQuestObjectAlias(QuestObject02_Family, akItemReference)
        SetStageOnce(20)
    ElseIf akBaseItem == OverseerPersonal_03_HighSchoolHolotape
        FillQuestObjectAlias(QuestObject03_HighSchool, akItemReference)
        SetStageOnce(30)
    ElseIf akBaseItem == OverseerPersonal_04_UniversityHolotape
        FillQuestObjectAlias(QuestObject04_University, akItemReference)
        SetStageOnce(40)
    ElseIf akBaseItem == OverseerPersonal_05_HouseHolotape
        FillQuestObjectAlias(QuestObject05_House, akItemReference)
        SetStageOnce(50)
    ElseIf akBaseItem == OverseerPersonal_06_MineHolotape
        FillQuestObjectAlias(QuestObject06_Mine, akItemReference)
        SetStageOnce(60)
    ElseIf akBaseItem == OverseerPersonalMineKeycard
        SetStageOnce(67)
    EndIf
EndEvent

Event OnItemEquipped(Form akBaseObject, ObjectReference akReference)
    If akBaseObject == OverseerPersonal_01_VTecAgHolotape
        SetStageOnce(15)
    ElseIf akBaseObject == OverseerPersonal_02_FamilyHolotape
        SetStageOnce(25)
    ElseIf akBaseObject == OverseerPersonal_03_HighSchoolHolotape
        SetStageOnce(35)
    ElseIf akBaseObject == OverseerPersonal_04_UniversityHolotape
        SetStageOnce(45)
    ElseIf akBaseObject == OverseerPersonal_05_HouseHolotape
        SetStageOnce(55)
    ElseIf akBaseObject == OverseerPersonal_06_MineHolotape
        SetStageOnce(65)
    EndIf
EndEvent

Event ObjectReference.OnHolotapePlay(ObjectReference akSender, ObjectReference akTerminalRef)
    If akSender == None
        Return
    EndIf

    Form playedHolotape = akSender.GetBaseObject()
    If playedHolotape == OverseerPersonal_01_VTecAgHolotape
        SetStageOnce(15)
    ElseIf playedHolotape == OverseerPersonal_02_FamilyHolotape
        SetStageOnce(25)
    ElseIf playedHolotape == OverseerPersonal_03_HighSchoolHolotape
        SetStageOnce(35)
    ElseIf playedHolotape == OverseerPersonal_04_UniversityHolotape
        SetStageOnce(45)
    ElseIf playedHolotape == OverseerPersonal_05_HouseHolotape
        SetStageOnce(55)
    ElseIf playedHolotape == OverseerPersonal_06_MineHolotape
        SetStageOnce(65)
    EndIf
EndEvent

Event OnAliasShutdown()
    ClearHolotapePlayRegistrations()
    RemoveAllInventoryEventFilters()
EndEvent

Event OnLocationChange(Location akOldLoc, Location akNewLoc)
    ReconcileBasement(akNewLoc)
EndEvent

Function ReconcileBasement(Location currentLocation)
    If myQuest == None || myPlayer == None || myQuest.IsStageDone(100) || currentLocation == None || SubMTRMountBlairWarehouseBasementLocation == None
        Return
    EndIf
    If currentLocation != SubMTRMountBlairWarehouseBasementLocation && !SubMTRMountBlairWarehouseBasementLocation.IsChild(currentLocation)
        Return
    EndIf
    If !myQuest.IsStageDone(70) && (!myQuest.IsStageDone(67) || myPlayer.GetValue(OverseerPersonal_Holotape06Played) < 1.0)
        Return
    EndIf
    SetStageOnce(70)
    ; The basement already contains Evan. Both the objective and OnDeath use EvanColl, not the obsolete single alias.
    RefCollectionAlias targets = myQuest.GetAlias(26) as RefCollectionAlias
    Actor evan = Game.GetFormFromFile(0x0052EC00, "SeventySix.esm") as Actor
    If targets == None || evan == None || !myQuest.IsStageDone(70)
        Return
    EndIf
    If targets.Find(evan) < 0
        targets.AddRef(evan)
    EndIf
    If evan.IsDead()
        SetStageOnce(100)
    EndIf
EndFunction

Function PrepareExistingQuestObject(Holotape holotapeBase, ReferenceAlias targetAlias)
    If myPlayer == None || holotapeBase == None || targetAlias == None
        Return
    EndIf
    If myPlayer.GetItemCount(holotapeBase) == 0 || targetAlias.GetReference() != None
        Return
    EndIf

    ObjectReference itemReference = myPlayer.PlaceAtMe(holotapeBase, 1, false, true, false)
    If itemReference == None
        Return
    EndIf
    itemReference.Enable()

    myPlayer.RemoveItem(holotapeBase, 1, true)
    targetAlias.ForceRefTo(itemReference)
    myPlayer.AddItem(itemReference, 1, true)
    RegisterHolotapePlay(targetAlias)
EndFunction

Function FillQuestObjectAlias(ReferenceAlias targetAlias, ObjectReference itemReference)
    If targetAlias != None && itemReference != None && targetAlias.GetReference() == None
        targetAlias.ForceRefTo(itemReference)
        RegisterHolotapePlay(targetAlias)
    EndIf
EndFunction

Function ReconcileHolotapePlayRegistrations()
    ClearHolotapePlayRegistrations()
    RegisterHolotapePlay(QuestObject01_VTecAg)
    RegisterHolotapePlay(QuestObject02_Family)
    RegisterHolotapePlay(QuestObject03_HighSchool)
    RegisterHolotapePlay(QuestObject04_University)
    RegisterHolotapePlay(QuestObject05_House)
    RegisterHolotapePlay(QuestObject06_Mine)
EndFunction

Function ClearHolotapePlayRegistrations()
    UnregisterHolotapePlay(QuestObject01_VTecAg)
    UnregisterHolotapePlay(QuestObject02_Family)
    UnregisterHolotapePlay(QuestObject03_HighSchool)
    UnregisterHolotapePlay(QuestObject04_University)
    UnregisterHolotapePlay(QuestObject05_House)
    UnregisterHolotapePlay(QuestObject06_Mine)
EndFunction

Function RegisterHolotapePlay(ReferenceAlias targetAlias)
    ObjectReference targetReference = None
    If targetAlias != None
        targetReference = targetAlias.GetReference()
    EndIf
    If targetReference != None
        RegisterForRemoteEvent(targetReference, "OnHolotapePlay")
    EndIf
EndFunction

Function UnregisterHolotapePlay(ReferenceAlias targetAlias)
    ObjectReference targetReference = None
    If targetAlias != None
        targetReference = targetAlias.GetReference()
    EndIf
    If targetReference != None
        UnregisterForRemoteEvent(targetReference, "OnHolotapePlay")
    EndIf
EndFunction

Function SetStageForOwnedForm(Form akBaseItem, Int aiStage)
    If akBaseItem != None && myPlayer.GetItemCount(akBaseItem) > 0
        SetStageOnce(aiStage)
    EndIf
EndFunction

Function SetStageOnce(Int aiStage)
    If myQuest != None && !myQuest.IsStageDone(aiStage)
        myQuest.SetStage(aiStage)
    EndIf
EndFunction
