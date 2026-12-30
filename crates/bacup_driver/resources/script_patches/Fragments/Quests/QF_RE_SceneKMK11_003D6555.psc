Function Fragment_Stage_0150_Item_00()
    If MTR08_CameraShakeSpell != None
        MTR08_CameraShakeSpell.Cast(Game.GetPlayer(), Game.GetPlayer())
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    ObjectReference site = Alias_DiggingSite02.GetReference()
    If site != None && MTR05_ExplosionMotherlodeBreach != None
        site.PlaceAtMe(MTR05_ExplosionMotherlodeBreach)
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
