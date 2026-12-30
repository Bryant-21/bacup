Event OnQuestInit()
    RegisterForRemoteEvent(RefCol_PrimeMobs, "OnDeath")
EndEvent

Event RefCollectionAlias.OnDeath(RefCollectionAlias akSender, ObjectReference akSenderRef, Actor akKiller)
    akSenderRef.AddItem(PrimeMeat, 1, True)
EndEvent

; The super mutant hunters arrive on their own clock, so they can crash any wave but the last.
Event OnTimer(Int aiTimerID)
    If aiTimerID == 1 && IsRunning() && !IsStageDone(500) && !IsStageDone(SuperMutant_WaveStage)
        SetStage(SuperMutant_WaveStage)
    EndIf
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID != 150 && auiStageID != 200 && auiStageID != 300 && auiStageID != 400 && auiStageID != 500 && auiStageID != SuperMutant_WaveStage
        Return
    EndIf
    Location site = Alias_Loc_Event.GetLocation()
    DefaultQuestEncounterWaveScript waves = (Self as Quest) as DefaultQuestEncounterWaveScript
    If !site || !waves || IsStageDone(9000) || IsStageDone(9999)
        Return
    EndIf
    If auiStageID == SuperMutant_WaveStage
        waves.StartEncounterWave(0)
        Return
    EndIf

    ; The seven minutes were set for a group: a lone hunter gets at least three more for every wave reached.
    B21:QuestTimer huntTimer = (Self as Quest) as B21:QuestTimer
    If huntTimer
        huntTimer.EnsureQuestTimerRemaining(180.0)
    EndIf
    If auiStageID == 200
        StartTimer(SuperMutant_WaveTimer as Float, 1)
    EndIf

    Int i = 0
    While i < HuntLocations.Length
        If HuntLocations[i].EventLocation == site
            If auiStageID == 150
                SetStage(HuntLocations[i].Stage_LocationSet)
            ElseIf auiStageID == 200
                waves.StartEncounterWave(HuntLocations[i].Wave0A)
                waves.StartEncounterWave(HuntLocations[i].Wave0B)
            ElseIf auiStageID == 300
                waves.StartEncounterWave(HuntLocations[i].Wave1A)
                waves.StartEncounterWave(HuntLocations[i].Wave1B)
            ElseIf auiStageID == 400
                waves.StartEncounterWave(HuntLocations[i].Wave2A)
                waves.StartEncounterWave(HuntLocations[i].Wave2B)
            Else
                waves.StartEncounterWave(HuntLocations[i].Wave3A)
                waves.StartEncounterWave(HuntLocations[i].Wave3B)
            EndIf
            Return
        EndIf
        i += 1
    EndWhile
EndEvent

; Called by the boss-kill stage before it ends the quest.
Function RewardHunter()
    Actor player = Game.GetPlayer()
    Int meatCount = 3
    If IsStageDone(103)
        meatCount = 5
    ElseIf IsStageDone(102)
        meatCount = 4
    EndIf
    player.AddItem(PrimeMeat, meatCount)
    ; E02A_MeatWeek_LL_Quest_Rewards_Good: the Meat Week plans, weapons and mods.
    player.AddItem(Game.GetFormFromFile(0x005566C9, "SeventySix.esm"), 1)
EndFunction
