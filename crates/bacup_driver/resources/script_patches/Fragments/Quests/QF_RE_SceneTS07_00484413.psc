Function Fragment_Stage_0100_Item_00()
    If HoldUpScene != None && !HoldUpScene.IsPlaying() && !IsStageDone(200) && !IsStageDone(300)
        HoldUpScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    Actor bandit = Alias_BanditHandy.GetActorReference()
    Actor victim = Alias_Player.GetActorReference()
    If bandit != None && Alias_BanditName != None
        Alias_BanditName.ForceRefTo(bandit)
    EndIf
    If bandit != None && !bandit.IsDead() && victim != None && !bandit.IsInCombat()
        bandit.StartCombat(victim)
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    If HoldUpScene != None && HoldUpScene.IsPlaying()
        HoldUpScene.Stop()
    EndIf
    If GoAwayScene != None && !GoAwayScene.IsPlaying() && !IsStageDone(200) && !IsStageDone(400)
        GoAwayScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
    If GoAwayScene != None && GoAwayScene.IsPlaying()
        GoAwayScene.Stop()
    EndIf
    Actor bandit = Alias_BanditHandy.GetActorReference()
    ObjectReference bag = Alias_BrownBag.GetReference()
    If bandit != None && !bandit.IsDead() && bag != None && !IsStageDone(200)
        bag.RemoveAllItems(bandit)
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
