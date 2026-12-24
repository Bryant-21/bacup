Function Fragment_Stage_0010_Item_00()
    If W05_RE_TravelBB03_ChasingSquirrel != None
        W05_RE_TravelBB03_ChasingSquirrel.Start()
    EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
    If W05_RE_TravelBB03_ChasingSquirrel != None && W05_RE_TravelBB03_ChasingSquirrel.IsPlaying()
        W05_RE_TravelBB03_ChasingSquirrel.Stop()
    EndIf
    If W05_RE_TravelBB03_SquirrelDiedScene != None
        W05_RE_TravelBB03_SquirrelDiedScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0110_Item_00()
    If W05_RE_TravelBB03_WhoGetsMeatScene != None
        W05_RE_TravelBB03_WhoGetsMeatScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0210_Item_00()
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
