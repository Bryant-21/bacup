Function Fragment_Stage_0100_Item_00()
    If IsStageDone(200) || IsStageDone(250) || IsStageDone(300) || IsStageDone(400)
        Return
    EndIf
    If TargetPlayerPursuingScene != None && TargetPlayerPursuingScene.IsPlaying()
        TargetPlayerPursuingScene.Stop()
    EndIf
    If TargetPlayerReachedScene != None && !TargetPlayerReachedScene.IsPlaying()
        TargetPlayerReachedScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
