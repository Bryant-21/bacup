Function Fragment_Stage_0100_Item_00()
    ; The soundtrack scenes loop on the same EyeBot until another scene interrupts them.
    If W05_RE_TravelBB01_NotInCombatScene != None && !IsStageDone(400)
        W05_RE_TravelBB01_NotInCombatScene.ForceStart()
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    If W05_RE_TravelBB01_InCombatScene != None && !IsStageDone(400)
        W05_RE_TravelBB01_InCombatScene.ForceStart()
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    If W05_RE_TravelBB01_SearchingScene != None && !IsStageDone(400)
        W05_RE_TravelBB01_SearchingScene.ForceStart()
    EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
    If DeadScene != None
        DeadScene.ForceStart()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
