Function Fragment_Stage_0050_Item_00()
    Actor emissary = Alias_MysteriousMan.GetActorReference()
    If emissary != None && !emissary.IsDead() && pExplosion != None
        emissary.PlaceAtMe(pExplosion)
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
