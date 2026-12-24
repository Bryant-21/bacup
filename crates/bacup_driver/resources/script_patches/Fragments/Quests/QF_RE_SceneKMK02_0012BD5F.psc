Function Fragment_Stage_0050_Item_00()
    RE_CreatePlayerInstancesScript instances = (Self as Quest) as RE_CreatePlayerInstancesScript
    If instances == None || instances.Alias_Target == None || instances.StoryManagerKeyword == None
        Return
    EndIf
    ObjectReference chest = instances.Alias_Target.GetReference()
    If chest != None
        RegisterForRemoteEvent(instances.Alias_Target, "OnActivate")
        instances.StoryManagerKeyword.SendStoryEvent(chest.GetCurrentLocation(), chest)
    EndIf
EndFunction

Event ReferenceAlias.OnActivate(ReferenceAlias akSender, ObjectReference akActionRef)
    If akSender == GetAlias(23) && akActionRef == Game.GetPlayer() && IsRunning()
        UnregisterForRemoteEvent(akSender, "OnActivate")
        Stop()
    EndIf
EndEvent

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction

Function Fragment_Stage_0500_Item_00()
    FailAllObjectives()
    Stop()
EndFunction

Function Fragment_Stage_0500_Item_01()
    FailAllObjectives()
    Stop()
EndFunction
