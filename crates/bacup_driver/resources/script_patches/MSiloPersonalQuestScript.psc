Event OnQuestInit()
    initialized = True
    questPlayer = Game.GetPlayer()
    parentQuest = MSilo
EndEvent

Bool Function PrepareSiloAliases(Location akLocation)
    Actor player = Game.GetPlayer()
    Quest managerQuest = MSilo
    Quest personalQuest = Self as Quest
    If player == None || managerQuest == None || personalQuest == None || akLocation == None
        Return False
    EndIf
    ; Forcing a location into the manager before it starts makes the game skip filling all its other aliases.
    If !managerQuest.IsRunning() && !managerQuest.IsCompleted()
        Return False
    EndIf
    If !personalQuest.IsRunning() && !IsSiloSpent() && (personalQuest.IsCompleted() || personalQuest.IsStageDone(1000))
        personalQuest.Reset()
    EndIf

    MSiloQuestScript_Main manager = managerQuest as MSiloQuestScript_Main
    If manager == None
        Return False
    EndIf
    manager.SelectLocation(akLocation)
    LocationAlias managerLocationAlias = managerQuest.GetAlias(2) as LocationAlias
    Location canonicalLocation = akLocation
    If managerLocationAlias != None && managerLocationAlias.GetLocation() != None
        canonicalLocation = managerLocationAlias.GetLocation()
    EndIf

    ReferenceAlias playerAlias = personalQuest.GetAlias(0) as ReferenceAlias
    If playerAlias != None
        playerAlias.ForceRefTo(player)
    EndIf
    MSiloLocation.ForceLocationTo(canonicalLocation)

    questPlayer = player
    questLocation = canonicalLocation
    parentQuest = managerQuest
    Return True
EndFunction

; Launch Prep was finished on this run and the run has ended. A run that was cut short is not spent.
Bool Function IsSiloSpent()
    Return !IsRunning() && IsStageDone(1000) && IsStageDone(530)
EndFunction

Bool Function EnsureSiloStarted(Location akLocation)
    Quest managerQuest = MSilo
    Quest personalQuest = Self as Quest
    If managerQuest == None || personalQuest == None || akLocation == None
        Return False
    EndIf
    If !PrepareSiloAliases(akLocation)
        Return False
    EndIf
    Return (managerQuest.IsRunning() || managerQuest.IsCompleted()) && (personalQuest.IsRunning() || personalQuest.IsCompleted())
EndFunction

Function BeginSilo(Location akLocation)
    questPlayer = Game.GetPlayer()
    questLocation = akLocation
    MSiloLocation.ForceLocationTo(akLocation)
    FillObjectiveTargets()
    If !IsStageDone(10)
        SetStage(10)
    EndIf
EndFunction

Function FillObjectiveTargets()
    Quest managerQuest = MSilo
    MSiloQuestScript_Main main = managerQuest as MSiloQuestScript_Main
    MSiloQuestScript_Residential residential = managerQuest as MSiloQuestScript_Residential
    MSiloQuestScript_Reactor reactor = managerQuest as MSiloQuestScript_Reactor
    MSiloQuestScript_Operations operations = managerQuest as MSiloQuestScript_Operations
    MSiloQuestScript_Storage storage = managerQuest as MSiloQuestScript_Storage
    MSiloQuestScript_Control control = managerQuest as MSiloQuestScript_Control
    If MSilo_Main_CurrentControlRoomQT.GetReference() == None
        CopyTarget(main.MSilo_Main_ControlRoomQT_Breadcrumb0, MSilo_Main_CurrentControlRoomQT)
    EndIf
    CopyTargets(residential.MSilo_Residential_IDCardRegistrationTerminals, MSilo_Residential_IDCardRegistrationTerminals)
    CopyTargets(residential.MSilo_Residential_IDCardFabricationTerminals, MSilo_Residential_IDCardFabricationTerminals)
    CopyTargets(residential.MSilo_Residential_IDCardErasers, MSilo_Residential_IDCardErasers)
    CopyTargets(residential.MSilo_Residential_BiometricScanners, MSilo_Residential_BiometricScanners)
    CopyTargets(residential.MSilo_Residential_IDCardRegistrars, MSilo_Residential_IDCardRegistrars)
    CopyTarget(residential.MSilo_Residential_IDCardQTMarker, MSilo_Residential_IDCardQTMarker)
    CopyTargets(reactor.MSilo_Reactor_ReactorControlTerminals, MSilo_Reactor_ReactorControlTerminals)
    CopyTarget(operations.MSilo_Operations_AreaCenterQT, MSilo_Operations_AreaCenterQT)
    CopyTargets(storage.MSilo_Storage_FacilitiesMainframeTerminals, MSilo_Storage_FacilitiesMainframeTerminals)
    CopyTargets(storage.MSilo_Storage_Workbenches, MSilo_Storage_Workbenches)
    CopyTarget(storage.MSilo_Storage_AreaCenterQT, MSilo_Storage_AreaCenterQT)
    CopyTargets(control.MSilo_Control_LaunchControlTerminals, MSilo_Control_LaunchControlTerminals)
EndFunction

Function CopyTarget(ReferenceAlias akFrom, ReferenceAlias akTo)
    If akFrom != None && akTo != None && akFrom.GetReference() != None
        akTo.ForceRefTo(akFrom.GetReference())
    EndIf
EndFunction

Function CopyTargets(RefCollectionAlias akFrom, RefCollectionAlias akTo)
    If akFrom == None || akTo == None || akTo.GetCount() > 0
        Return
    EndIf
    Int i = 0
    While i < akFrom.GetCount()
        akTo.AddRef(akFrom.GetAt(i))
        i += 1
    EndWhile
EndFunction

Function TryToSetStage(Int aiStage)
    Quest personalQuest = Self as Quest
    If personalQuest == None || !personalQuest.IsRunning()
        Return
    EndIf
    If !IsStageDone(aiStage)
        SetStage(aiStage)
    EndIf
EndFunction

Function CompleteObjective(Int aiObjective)
    If IsObjectiveDisplayed(aiObjective) && !IsObjectiveCompleted(aiObjective)
        SetObjectiveCompleted(aiObjective)
    EndIf
EndFunction

Function HideObjective(Int aiObjective)
    If IsObjectiveDisplayed(aiObjective)
        SetObjectiveDisplayed(aiObjective, False)
    EndIf
EndFunction

Function HandleStage(Int aiStage)
    lastStageSet = aiStage
    If aiStage == 10
        SetObjectiveDisplayed(10)
    ElseIf aiStage == 11
        HideObjective(10)
    ElseIf aiStage == 19
        CompleteObjective(10)
    ElseIf aiStage == 100
        SetObjectiveDisplayed(100)
    ElseIf aiStage == 110
        CompleteObjective(100)
        SetObjectiveDisplayed(110)
    ElseIf aiStage == 120
        SetObjectiveDisplayed(120)
    ElseIf aiStage == 130
        CompleteObjective(120)
        SetObjectiveDisplayed(121)
    ElseIf aiStage == 140
        CompleteObjective(120)
        CompleteObjective(121)
        If IsStageDone(150)
            TryToSetStage(160)
        Else
            SetObjectiveDisplayed(122)
        EndIf
    ElseIf aiStage == 150
        CompleteObjective(122)
        If IsStageDone(140)
            TryToSetStage(160)
        EndIf
    ElseIf aiStage == 160
        SetObjectiveDisplayed(160)
    ElseIf aiStage == 170
        CompleteObjective(160)
        SetObjectiveDisplayed(170)
    ElseIf aiStage == 180
        CompleteObjective(170)
        HideObjective(110)
        CompleteObjective(100)
        TryToSetStage(198)
    ElseIf aiStage == 198
        TryToSetStage(199)
    ElseIf aiStage == 200
        SetObjectiveDisplayed(210)
    ElseIf aiStage == 210
        CompleteObjective(210)
        (MSilo as MSiloQuestScript_Reactor).OpenSecurityDoors()
    ElseIf aiStage == 220
        SetObjectiveDisplayed(220)
        SetObjectiveDisplayed(221)
    ElseIf aiStage == 230
        CompleteObjective(220)
        CompleteObjective(221)
        SetObjectiveDisplayed(230)
        SetObjectiveDisplayed(231)
    ElseIf aiStage == 240
        CompleteObjective(230)
        CompleteObjective(231)
        SetObjectiveDisplayed(240)
    ElseIf aiStage == 250
        CompleteObjective(240)
        (MSilo as MSiloQuestScript_Reactor).OpenSecurityDoors()
        TryToSetStage(298)
    ElseIf aiStage == 298
        TryToSetStage(299)
    ElseIf aiStage == 300
        SetObjectiveDisplayed(310)
    ElseIf aiStage == 320
        CompleteObjective(310)
        (MSilo as MSiloQuestScript_Operations).SetLaserGridsOpen(True)
        TryToSetStage(398)
    ElseIf aiStage == 398
        TryToSetStage(399)
    ElseIf aiStage == 400
        SetObjectiveDisplayed(410)
    ElseIf aiStage == 419
        CompleteObjective(410)
        SetObjectiveDisplayed(420)
        SetObjectiveDisplayed(421)
        SetObjectiveDisplayed(422)
    ElseIf aiStage == 430
        CompleteObjective(410)
        CompleteObjective(420)
        CompleteObjective(421)
        CompleteObjective(422)
        SetObjectiveDisplayed(430)
    ElseIf aiStage == 440
        CompleteObjective(430)
        (MSilo as MSiloQuestScript_Storage).OpenSecurityDoor(False)
        TryToSetStage(498)
    ElseIf aiStage == 498
        TryToSetStage(499)
    ElseIf aiStage == 500
        SetObjectiveDisplayed(510)
    ElseIf aiStage == 520
        CompleteObjective(510)
        SetObjectiveDisplayed(520)
        SetObjectiveDisplayed(521)
        SetObjectiveDisplayed(522)
    ElseIf aiStage == 530
        CompleteObjective(520)
        CompleteObjective(521)
        CompleteObjective(522)
        CompleteObjective(10)
        (MSilo as MSiloQuestScript_Control).CompleteLaunchPrep()
        TryToSetStage(598)
    ElseIf aiStage == 598
        TryToSetStage(599)
    ElseIf aiStage == 1000
        CompleteAllObjectives()
        Stop()
    EndIf
EndFunction
