Function Fragment_Stage_0200_Item_00()
    DefaultQuestEncounterWaveScript waves = (Self as Quest) as DefaultQuestEncounterWaveScript
    If waves != None && !IsStageDone(300) && !IsStageDone(400) && !IsStageDone(500)
        waves.StartEncounterWave(0)
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    If IsStageDone(400) || IsStageDone(500)
        Return
    EndIf
    Actor first = Alias_Protectron01.GetActorReference()
    Actor second = Alias_Protectron02.GetActorReference()
    If (first == None || first.IsDead()) && (second == None || second.IsDead())
        SetStage(400)
    ElseIf SuccessScene != None && !SuccessScene.IsPlaying()
        SuccessScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0325_Item_00()
    If IsStageDone(350) && !IsStageDone(400) && !IsStageDone(500)
        SetStage(400)
    EndIf
EndFunction

Function Fragment_Stage_0350_Item_00()
    If IsStageDone(325) && !IsStageDone(400) && !IsStageDone(500)
        SetStage(400)
    EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
    Stop()
EndFunction

Function Fragment_Stage_0500_Item_00()
    Stop()
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
