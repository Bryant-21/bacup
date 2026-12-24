Function Fragment_Stage_1000_Item_00()
    RearmEncounter()
EndFunction

Function Fragment_Stage_1000_Item_01()
    RearmEncounter()
EndFunction

Function RearmEncounter()
    RETriggerScript triggerRef = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerRef != None && triggerRef.inStateOff
        triggerRef.ReArmTrigger()
    EndIf
EndFunction
