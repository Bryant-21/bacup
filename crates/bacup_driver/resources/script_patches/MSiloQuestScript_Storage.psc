Event OnQuestInit()
    Initialize()
EndEvent

Function Initialize()
    Quest siloQuest = Self as Quest
    MSiloStorage = Self
    MSiloMain = siloQuest as MSiloQuestScript_Main
    MSiloControl = siloQuest as MSiloQuestScript_Control
    MSiloReactor = siloQuest as MSiloQuestScript_Reactor
    MSiloOperations = siloQuest as MSiloQuestScript_Operations
    MSiloResidential = siloQuest as MSiloQuestScript_Residential
    CONST_Storage_EntryStage = 400
    CONST_Storage_ReadFacilitiesMainframeTerminal = 419
    CONST_Storage_ReplaceTheMainframeCores = 420
    CONST_Storage_OpenTheSecurityDoor = 430
    CONST_Storage_CompletedEvent = 440
    CONST_Storage_GiveMidquestReward = 498
    Storage_MainframeCoresMax = MSilo_Storage_MainframePanelsAll.GetCount()
    Storage_MainframeCoresCurrent = MSilo_Storage_MainframePanels_Replaced.GetCount()
    If Storage_MainframeCoresMax <= 0
        Storage_MainframeCoresMax = 1
    EndIf
    isEventEnabled = True
    UpdateTerminals()
EndFunction

MSiloPersonalQuestScript Function GetPersonalQuest()
    Quest personalQuest = Game.GetFormFromFile(0x003E03AA, "SeventySix.esm") as Quest
    MSiloPersonalQuestScript personal = personalQuest as MSiloPersonalQuestScript
    If personal != None && !personalQuest.IsRunning()
        personal.EnsureSiloStarted(Game.GetPlayer().GetCurrentLocation())
    EndIf
    Return personal
EndFunction

Function HandlePanelActivation(ObjectReference akPanel, ObjectReference akActivator)
    If akActivator != Game.GetPlayer()
        Return
    EndIf
    If MSilo_Storage_ReplacementPanelActivatorsAll.Find(akPanel) >= 0
        akPanel.Disable()
        MSilo_Storage_ReplacementPanelActivators_Disabled.AddRef(akPanel)
        akActivator.AddItem(MSilo_Storage_ReplacementPanelIntact, 1)
        Return
    EndIf
    DefaultMultiStateActivator slot = akPanel as DefaultMultiStateActivator
    If slot == None || akPanel.GetValue(MSilo_Storage_FacilitiesMainframeRepairedValue) >= 1.0
        Return
    EndIf
    ; Slot states: 0 damaged core, 1 empty, 2 replaced.
    If slot.CurrentStateIndex == 0
        akActivator.AddItem(MSilo_Storage_ReplacementPanelDamaged, 1)
        OBJMissileSiloConsoleUninstall.Play(akPanel)
        slot.SetLocalState(1)
        Return
    EndIf
    If akActivator.GetItemCount(MSilo_Storage_ReplacementPanelIntact) < 1
        MSilo_Storage_FacilitiesMainframeSlotNeedsCore.Show()
        Return
    EndIf

    akActivator.RemoveItem(MSilo_Storage_ReplacementPanelIntact, 1, True)
    akPanel.SetValue(MSilo_Storage_FacilitiesMainframeRepairedValue, 1.0)
    OBJMissileSiloConsoleInstall.Play(akPanel)
    slot.SetLocalState(2)
    MSilo_Storage_MainframePanels_Replaced.AddRef(akPanel)
    Storage_MainframeCoresCurrent = MSilo_Storage_MainframePanels_Replaced.GetCount()
    UpdateTerminals()
    MSiloPersonalQuestScript personal = GetPersonalQuest()
    PublishCoreCounts(personal)
    If personal != None && Storage_MainframeCoresCurrent >= Storage_MainframeCoresMax
        personal.TryToSetStage(430)
    EndIf
EndFunction

Function RegisterTerminals()
    RegisterForRemoteEvent(MSilo_Storage_FacilitiesMainframeTerminals, "OnActivate")
EndFunction

; The broken mainframe's page has no menu item, so using the terminal is all a script can see.
Event RefCollectionAlias.OnActivate(RefCollectionAlias akSender, ObjectReference akSenderRef, ObjectReference akActionRef)
    If akSender != MSilo_Storage_FacilitiesMainframeTerminals || akActionRef != Game.GetPlayer()
        Return
    EndIf
    MSiloPersonalQuestScript personal = GetPersonalQuest()
    If personal != None && !personal.IsStageDone(430)
        PublishCoreCounts(personal)
        personal.TryToSetStage(419)
    EndIf
EndEvent

Function RestoreArea()
    Actor playerRef = Game.GetPlayer()
    playerRef.SetValue((MSiloMain.MSiloPersonal as MSiloPersonalQuestScript).MSilo_Storage_SuccessfulBootValue, 0.0)
    playerRef.RemoveItem(MSilo_Storage_ReplacementPanelIntact, playerRef.GetItemCount(MSilo_Storage_ReplacementPanelIntact), True)
    playerRef.RemoveItem(MSilo_Storage_ReplacementPanelDamaged, playerRef.GetItemCount(MSilo_Storage_ReplacementPanelDamaged), True)
    Int i = 0
    While i < MSilo_Storage_ReplacementPanelActivators_Disabled.GetCount()
        MSilo_Storage_ReplacementPanelActivators_Disabled.GetAt(i).Enable()
        i += 1
    EndWhile
    i = 0
    While i < MSilo_Storage_MainframePanelsAll.GetCount()
        ObjectReference slotRef = MSilo_Storage_MainframePanelsAll.GetAt(i)
        slotRef.SetValue(MSilo_Storage_FacilitiesMainframeRepairedValue, 0.0)
        slotRef.BlockActivation(False, False)
        (slotRef as DefaultMultiStateActivator).SetLocalState(0, False)
        i += 1
    EndWhile
    Storage_MainframeCoresCurrent = 0
    UpdateTerminals()
    Default2StateActivator exitDoor = MSilo_Storage_ExitDoor.GetReference() as Default2StateActivator
    If exitDoor != None
        exitDoor.SetOpenNoWait(False)
    EndIf
EndFunction

Function PublishCoreCounts(Quest personal)
    B21:QuestVariables variables = personal as B21:QuestVariables
    If variables != None && personal.IsRunning()
        variables.SetVariable("Storage_MainframeCoresCurrent", Storage_MainframeCoresCurrent as Float)
        variables.SetVariable("Storage_MainframeCoresMax", Storage_MainframeCoresMax as Float)
    EndIf
EndFunction

Function FinishMainframeBoot(ObjectReference akTerminalRef)
    MSiloPersonalQuestScript personal = GetPersonalQuest()
    If personal == None
        Return
    EndIf
    ; The terminal's menu asks the player for this value, not the terminal.
    Game.GetPlayer().SetValue(personal.MSilo_Storage_SuccessfulBootValue, 1.0)
    PublishCoreCounts(personal)
    If Storage_MainframeCoresCurrent >= Storage_MainframeCoresMax
        personal.TryToSetStage(430)
    EndIf
EndFunction

Function OpenSecurityDoor(Bool abSetStage = True)
    Default2StateActivator exitDoor = MSilo_Storage_ExitDoor.GetReference() as Default2StateActivator
    If exitDoor != None
        exitDoor.SetOpenNoWait(True)
    EndIf
    If abSetStage
        GetPersonalQuest().TryToSetStage(440)
    EndIf
EndFunction

Function UpdateTerminal(ObjectReference akTerminalRef)
    If akTerminalRef != None
        akTerminalRef.SetValue(MSilo_Storage_FacilitiesMainframeRepairedValue, (Storage_MainframeCoresCurrent >= Storage_MainframeCoresMax) as Float)
    EndIf
EndFunction

Function UpdateTerminals()
    Int i = 0
    While i < MSilo_Storage_FacilitiesMainframeTerminals.GetCount()
        UpdateTerminal(MSilo_Storage_FacilitiesMainframeTerminals.GetAt(i))
        i += 1
    EndWhile
EndFunction
