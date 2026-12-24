Event OnLocationChange(Location akOldLoc, Location akNewLoc)
    If akNewLoc == None
        Return
    EndIf

    ObjectReference player = Self.GetReference()
    If player == None
        Return
    EndIf

    If akNewLoc == LocCranberryWatogaLocation
        If PlayerKeywordWatoga.GetReference() != player
            PlayerKeywordWatoga.ForceRefTo(player)
        EndIf
    ElseIf akNewLoc == LocForestWadeAirportLocation
        If PlayerKeywordWadeAirport.GetReference() != player
            PlayerKeywordWadeAirport.ForceRefTo(player)
        EndIf
    ElseIf akNewLoc == LocSwampValleyGalleriaLocation
        If PlayerKeywordValleyGalleria.GetReference() != player
            PlayerKeywordValleyGalleria.ForceRefTo(player)
        EndIf
    ElseIf akNewLoc == LocToxicEasternRegionalPenLocation
        If PlayerKeywordEasternRegional.GetReference() != player
            PlayerKeywordEasternRegional.ForceRefTo(player)
        EndIf
    ElseIf akNewLoc == LocToxicWavyWillardsWaterparkLocation
        If PlayerKeywordWavyWillards.GetReference() != player
            PlayerKeywordWavyWillards.ForceRefTo(player)
        EndIf
    EndIf
EndEvent

Event OnAliasInit()
    AddInventoryEventFilter(None)
    RefreshRepairProgress(True)
EndEvent

Event OnPlayerLoadGame()
    RefreshRepairProgress(True)
    WatchWrenHandIn()
EndEvent

Function WatchWrenHandIn()
    Quest owner = GetOwningQuest()
    If owner == None || !owner.IsRunning() || !owner.IsStageDone(410) || owner.IsStageDone(420) || owner.IsStageDone(9000) || owner.IsStageDone(9990)
        Return
    EndIf
    Scene handIn = Game.GetFormFromFile(0x0054FAA3, "SeventySix.esm") as Scene
    If handIn != None && handIn.IsPlaying()
        RegisterForRemoteEvent(handIn, "OnEnd")
    Else
        ; If the walk-away phase never ran, Wren's return greeting still needs 420.
        owner.SetStage(420)
    EndIf
EndFunction

Event Scene.OnEnd(Scene akSender)
    UnregisterForRemoteEvent(akSender, "OnEnd")
    WatchWrenHandIn()
EndEvent

Event OnAliasShutdown()
    UnregisterForAllRemoteEvents()
    RemoveAllInventoryEventFilters()
EndEvent

Event OnItemAdded(Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
    RefreshRepairProgress()
EndEvent

Event OnItemRemoved(Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akDestContainer)
    RefreshRepairProgress()
EndEvent

; FO4 cannot use a QuestObject as the broken tube component of recipe 54FA98.
Function ReleaseRepairComponent(ObjectReference player, MiscObject brokenTube)
    DefaultQuestRemovePlayersScript cleanup = GetOwningQuest() as DefaultQuestRemovePlayersScript
    If cleanup == None || cleanup.QuestItemsToCleanUpArray == None
        Return
    EndIf
    Int index = 0
    While index < cleanup.QuestItemsToCleanUpArray.Length
        ReferenceAlias itemAlias = cleanup.QuestItemsToCleanUpArray[index].QuestItemToCleanUp
        If itemAlias != None
            ObjectReference item = itemAlias.GetReference()
            If item && item.GetBaseObject() == brokenTube && item.GetContainer() == player
                itemAlias.Clear()
            EndIf
        EndIf
        index += 1
    EndWhile
EndFunction

Function RefreshRepairProgress(Bool abReleaseComponent = False)
    Quest owner = GetOwningQuest()
    If owner == None || !owner.IsRunning() || !owner.IsStageDone(300) || owner.IsStageDone(iTalkToWrenStage) || owner.IsStageDone(9990)
        Return
    EndIf
    ObjectReference player = GetReference()
    W05_Daily_R01_QuestScript_NEW techQuest = owner as W05_Daily_R01_QuestScript_NEW
    If player == None || techQuest == None || techQuest.W05_Daily_R01_TechBroken == None || W05_Daily_R01_Tech == None
        Return
    EndIf
    If abReleaseComponent
        ReleaseRepairComponent(player, techQuest.W05_Daily_R01_TechBroken)
    EndIf

    Int brokenTotal = techQuest.TechBroken
    If brokenTotal <= 0
        brokenTotal = 1
    EndIf
    Int brokenLeft = player.GetItemCount(techQuest.W05_Daily_R01_TechBroken)
    Int repaired = brokenTotal - brokenLeft
    ; The removal can arrive before the recipe output, or simply be a transfer.
    Int gained = player.GetItemCount(W05_Daily_R01_Tech) - (techQuest.TechTotal - brokenTotal)
    If repaired > gained
        repaired = gained
    EndIf
    If repaired < 0
        repaired = 0
    EndIf

    B21:QuestVariables questVariables = owner as B21:QuestVariables
    If questVariables != None
        questVariables.SetVariable(BrokenTechCount, repaired as Float)
        questVariables.SetVariable(BrokenTechTotal, brokenTotal as Float)
    EndIf

    If repaired >= brokenTotal
        owner.SetStage(iTalkToWrenStage)
    EndIf
EndFunction
