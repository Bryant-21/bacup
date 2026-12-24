Function AssignCoreToProtectron(RefCollectionAlias akSpawnedProtectrons)
    If akSpawnedProtectrons == None || akSpawnedProtectrons.GetCount() == 0
        Return
    EndIf
    If CoresInHolding == None || CoresInHolding.GetCount() == 0 || CoresInWorld == None
        Return
    EndIf

    ObjectReference protectronRef = akSpawnedProtectrons.GetAt(0)
    Actor protectron = protectronRef as Actor
    If protectron != None && protectron.IsDead()
        Return
    EndIf
    ReferenceAlias holdingAlias = GetAlias(67) as ReferenceAlias
    If protectronRef == None || holdingAlias == None || holdingAlias.GetReference() == None
        Return
    EndIf
    Int index = 0
    While index < CoresInHolding.GetCount()
        ObjectReference coreRef = CoresInHolding.GetAt(index)
        If coreRef != None && coreRef.GetContainer() == holdingAlias.GetReference()
            Form coreForm = coreRef.GetBaseObject()
            If coreForm == None || protectronRef.GetItemCount(coreForm) > 0
                Return
            EndIf
            CoresInHolding.RemoveRef(coreRef)
            If CoresInWorld.Find(coreRef) < 0
                CoresInWorld.AddRef(coreRef)
            EndIf
            protectronRef.AddItem(coreRef, 1, True)
            Return
        EndIf
        index += 1
    EndWhile
EndFunction

Event OnQuestInit()
    RegisterSiteTriggers()
EndEvent

Event OnQuestShutdown()
    RegisterSiteTriggers(False)
EndEvent

Function RegisterSiteTriggers(Bool abRegister = True)
    Int index = 0
    While index < 3
        ReferenceAlias triggerAlias = GetAlias(63 + index) as ReferenceAlias
        If triggerAlias != None
            ObjectReference triggerRef = triggerAlias.GetReference()
            If triggerRef != None
                UnregisterForRemoteEvent(triggerRef, "OnTriggerEnter")
                If abRegister
                    RegisterForRemoteEvent(triggerRef, "OnTriggerEnter")
                EndIf
            EndIf
        EndIf
        index += 1
    EndWhile
EndFunction

Event ObjectReference.OnTriggerEnter(ObjectReference akSender, ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer() || !IsRunning() || !IsStageDone(100) || IsStageDone(200)
        Return
    EndIf
    Int index = 0
    Int visitStage = 110
    While index < 3
        ReferenceAlias triggerAlias = GetAlias(63 + index) as ReferenceAlias
        If triggerAlias != None && triggerAlias.GetReference() == akSender
            If IsStageDone(visitStage)
                StartSiteEncounter(index)
            Else
                SetStage(visitStage)
            EndIf
            Return
        EndIf
        index += 1
        visitStage += 10
    EndWhile
EndEvent

Function StartSiteEncounter(Int aiWaveIndex)
    If !IsRunning() || !IsStageDone(100) || IsStageDone(200) || aiWaveIndex < 0 || aiWaveIndex > 2
        Return
    EndIf
    If IsObjectiveDisplayed(50)
        SetObjectiveCompleted(50, True)
    EndIf
    RegisterSiteTriggers()
    DefaultQuestEncounterWaveScript waves = (Self as Quest) as DefaultQuestEncounterWaveScript
    B21:EncounterWaveCatalog catalog = (Self as Quest) as B21:EncounterWaveCatalog
    If waves == None || catalog == None || waves.EncounterWaves == None || aiWaveIndex >= waves.EncounterWaves.Length
        Return
    EndIf
    DefaultQuestEncounterWaveScript:EncounterWaveData waveData = waves.EncounterWaves[aiWaveIndex]
    If waveData.WaveRefCollection == None || waves.ResolveWaveSpawnPoint(waveData) == None || catalog.VariantCount(aiWaveIndex) < 1
        Return
    EndIf
    If waveData.WaveRefCollection.GetCount() == 0 && !waves.IsEncounterWaveSpawning(aiWaveIndex)
        waves.StartEncounterWave(aiWaveIndex)
    EndIf
    If IsRunning() && !IsStageDone(200)
        AssignCoreToProtectron(waveData.WaveRefCollection)
    EndIf
EndFunction
