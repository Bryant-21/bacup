Function Fragment_Stage_0300_Item_00()
    Actor guard = Actor_RustGuard.GetActorReference()
    If guard != None && !guard.IsDead() && !IsStageDone(350) && Scene_PlayerIsKiller != None
        If Execution != None && Execution.IsPlaying()
            Execution.Stop()
        EndIf
        Scene_PlayerIsKiller.Start()
    EndIf
EndFunction

Function Fragment_Stage_0350_Item_00()
    Actor guard = Actor_RustGuard.GetActorReference()
    If guard != None && !guard.IsDead() && !IsStageDone(300) && Scene_RaiderIsKiller != None
        Scene_RaiderIsKiller.Start()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
