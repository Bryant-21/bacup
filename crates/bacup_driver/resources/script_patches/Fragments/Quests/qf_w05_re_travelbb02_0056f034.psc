Function Fragment_Stage_0100_Item_00()
    If W05_RE_TravelBB02_RunnerScene != None && W05_RE_TravelBB02_RunnerScene.IsPlaying()
        W05_RE_TravelBB02_RunnerScene.Stop()
    EndIf
    If W05_RE_TravelBB02_ChickenDiedScene != None
        W05_RE_TravelBB02_ChickenDiedScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
