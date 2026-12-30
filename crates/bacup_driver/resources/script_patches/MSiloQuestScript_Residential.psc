Event OnQuestInit()
    Initialize()
EndEvent

Function Initialize()
    Quest siloQuest = Self as Quest
    MSiloResidential = Self
    MSiloMain = siloQuest as MSiloQuestScript_Main
    MSiloControl = siloQuest as MSiloQuestScript_Control
    MSiloStorage = siloQuest as MSiloQuestScript_Storage
    MSiloOperations = siloQuest as MSiloQuestScript_Operations
    MSiloReactor = siloQuest as MSiloQuestScript_Reactor
    CONST_Generic_ShowControlRoomObjectiveStage = 10
    CONST_Generic_HideControlRoomObjectiveStage = 11
    CONST_Residential_EnteredAreaStage = 100
    CONST_Residential_ReadRegistrationTerminalStage = 110
    CONST_Residential_ReadFabricationTerminalStage = 120
    CONST_Residential_GotPrewarIDCardStage = 130
    CONST_Residential_WipedIDCardStage = 140
    CONST_Residential_GotBiometricDataStage = 150
    CONST_Residential_FabricatedIDCardStage = 170
    CONST_Residential_RegisteredIDCardStage = 180
    CONST_Residential_GiveMidquestReward = 198
    isEventEnabled = True
    hasInitialized = True
EndFunction

MSiloPersonalQuestScript Function GetPersonalQuest()
    Quest personalQuest = Game.GetFormFromFile(0x003E03AA, "SeventySix.esm") as Quest
    MSiloPersonalQuestScript personal = personalQuest as MSiloPersonalQuestScript
    If personal != None && !personalQuest.IsRunning()
        personal.EnsureSiloStarted(Game.GetPlayer().GetCurrentLocation())
    EndIf
    Return personal
EndFunction

Function BeginBiometricEnrollment()
    MSiloPersonalQuestScript personal = GetPersonalQuest()
    personal.TryToSetStage(110)
    personal.TryToSetStage(120)
EndFunction

Function ReadRegistrationTerminal()
    GetPersonalQuest().TryToSetStage(110)
EndFunction

Function HandleIDCardActivation(ObjectReference akCard, ObjectReference akActivator)
    If akActivator != Game.GetPlayer()
        Return
    EndIf
    akActivator.AddItem(MSilo_Residential_PrewarIDCard, 1, True)
    akCard.Disable()
    If Residential_DisabledIDCardActivators == None
        Residential_DisabledIDCardActivators = new ObjectReference[0]
    EndIf
    Residential_DisabledIDCardActivators.Add(akCard)
    MSiloPersonalQuestScript personal = GetPersonalQuest()
    personal.TryToSetStage(120)
    personal.TryToSetStage(130)
EndFunction

; The readers and the scanner are plain furniture and FO4 card readers: they check the card, but only
; the quest can trade it.
Function RegisterStations()
    lock_Residential = False
    RegisterForRemoteEvent(MSilo_Residential_IDCardErasers, "OnActivate")
    RegisterForRemoteEvent(MSilo_Residential_BiometricScanners, "OnActivate")
    RegisterForRemoteEvent(MSilo_Residential_IDCardRegistrars, "OnActivate")
EndFunction

Event RefCollectionAlias.OnActivate(RefCollectionAlias akSender, ObjectReference akSenderRef, ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer() || lock_Residential
        Return
    EndIf
    lock_Residential = True
    If akSender == MSilo_Residential_IDCardErasers
        TradeCard(MSilo_Residential_PrewarIDCard, MSilo_Residential_BlankIDCard, 140)
    ElseIf akSender == MSilo_Residential_IDCardRegistrars
        TradeCard(MSilo_Residential_PlayerIDCard, MSilo_Residential_AuthorizedPlayerIDCard, 180)
    ElseIf akSender == MSilo_Residential_BiometricScanners
        RunBiometricScan(akSenderRef)
    EndIf
    lock_Residential = False
EndEvent

Function TradeCard(Form akTaken, Form akGiven, Int aiStage)
    Actor playerRef = Game.GetPlayer()
    If playerRef.GetItemCount(akTaken) < 1
        Return
    EndIf
    ; The reader itself looks for the card first; taking it at once would make the reader refuse.
    Utility.Wait(1.5)
    If playerRef.GetItemCount(akTaken) < 1
        Return
    EndIf
    playerRef.RemoveItem(akTaken, playerRef.GetItemCount(akTaken), True)
    playerRef.AddItem(akGiven, 1)
    GetPersonalQuest().TryToSetStage(aiStage)
EndFunction

Function RunBiometricScan(ObjectReference akScanner)
    Actor playerRef = Game.GetPlayer()
    MSiloPersonalQuestScript personal = GetPersonalQuest()
    If personal.IsStageDone(170) || playerRef.GetItemCount(MSilo_Residential_BiometricData) > 0
        Return
    EndIf
    personal.SetObjectiveDisplayed(145)
    Int ticks = 0
    While ticks < 10 && playerRef.GetDistance(akScanner) < 256.0
        Utility.Wait(0.5)
        ticks += 1
    EndWhile
    personal.SetObjectiveDisplayed(145, False)
    If ticks < 10
        Return
    EndIf
    playerRef.AddItem(MSilo_Residential_BiometricData, 1)
    MSilo_Residential_BiometricScannerScanCompleted.Show()
    personal.TryToSetStage(150)
EndFunction

Function FabricateIDCard(ObjectReference akTerminalRef)
    Actor playerRef = Game.GetPlayer()
    If playerRef.GetItemCount(MSilo_Residential_BlankIDCard) < 1 || playerRef.GetItemCount(MSilo_Residential_BiometricData) < 1
        Return
    EndIf
    playerRef.RemoveItem(MSilo_Residential_BlankIDCard, playerRef.GetItemCount(MSilo_Residential_BlankIDCard), True)
    playerRef.RemoveItem(MSilo_Residential_BiometricData, playerRef.GetItemCount(MSilo_Residential_BiometricData), True)
    If OBJTerminalMissileSiloIDCardPrint != None
        OBJTerminalMissileSiloIDCardPrint.Play(akTerminalRef)
    EndIf
    playerRef.AddItem(MSilo_Residential_PlayerIDCard, 1)
    GetPersonalQuest().TryToSetStage(170)
EndFunction

Function RestoreArea()
    Actor playerRef = Game.GetPlayer()
    playerRef.RemoveItem(MSilo_Residential_PrewarIDCard, playerRef.GetItemCount(MSilo_Residential_PrewarIDCard), True)
    playerRef.RemoveItem(MSilo_Residential_BlankIDCard, playerRef.GetItemCount(MSilo_Residential_BlankIDCard), True)
    playerRef.RemoveItem(MSilo_Residential_BiometricData, playerRef.GetItemCount(MSilo_Residential_BiometricData), True)
    playerRef.RemoveItem(MSilo_Residential_PlayerIDCard, playerRef.GetItemCount(MSilo_Residential_PlayerIDCard), True)
    playerRef.RemoveItem(MSilo_Residential_AuthorizedPlayerIDCard, playerRef.GetItemCount(MSilo_Residential_AuthorizedPlayerIDCard), True)
    Int i = 0
    While Residential_DisabledIDCardActivators != None && i < Residential_DisabledIDCardActivators.Length
        Residential_DisabledIDCardActivators[i].Enable()
        i += 1
    EndWhile
    Residential_DisabledIDCardActivators = None
    i = 0
    While i < MSilo_Residential_LaserGrids.GetCount()
        MSilo_Residential_LaserGrids.GetAt(i).Enable()
        i += 1
    EndWhile
EndFunction
