Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerRef = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerRef != None && triggerRef.inStateOff
        triggerRef.ReArmTrigger()
    EndIf
EndFunction
