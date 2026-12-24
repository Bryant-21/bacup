Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

Event OnQuestShutdown()
    ; Stage 1000 lacks RunOnStop and the aliases are already empty here.
    REScript encounter = (Self as Quest) as REScript
    If encounter != None
        RETriggerScript triggerScript = encounter.myTrigger
        If triggerScript != None && triggerScript.myQuest == Self && triggerScript.inStateOff
            triggerScript.ReArmTrigger()
        EndIf
    EndIf
EndEvent
