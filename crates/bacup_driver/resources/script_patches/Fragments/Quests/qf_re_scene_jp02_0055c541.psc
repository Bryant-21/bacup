Function Fragment_Stage_0015_Item_00()
    DefaultQuestEncounterWaveScript waves = (Self as Quest) as DefaultQuestEncounterWaveScript
    If waves != None && waves.WaveUsesCatalog(0) && !IsStageDone(16) && !IsStageDone(20)
        waves.StartEncounterWave(0)
    EndIf
    ; FO4's dead-count group has no stage for the first of the two.
    RegisterForRemoteEvent(GetAlias(18) as ReferenceAlias, "OnDeath")
    RegisterForRemoteEvent(GetAlias(20) as ReferenceAlias, "OnDeath")
EndFunction

Event ReferenceAlias.OnDeath(ReferenceAlias akSender, Actor akKiller)
    If !IsStageDone(18)
        SetStage(18)
    EndIf
EndEvent

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
