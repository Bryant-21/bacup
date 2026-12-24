Function Fragment_Stage_0100_Item_00()
    If pRE_Travel_Zetan_03_RunnerScene != None && pRE_Travel_Zetan_03_RunnerScene.IsPlaying()
        pRE_Travel_Zetan_03_RunnerScene.Stop()
    EndIf
    ReferenceAlias runner = GetAlias(21) as ReferenceAlias
    If runner != None && runner.GetActorReference() != None && !runner.GetActorReference().IsDead()
        If pRE_Travel_Zetan_03_ZetansDead != None && !pRE_Travel_Zetan_03_ZetansDead.IsPlaying()
            pRE_Travel_Zetan_03_ZetansDead.Start()
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
