Function Fragment_Stage_0020_Item_00()
    If REAssaultFactionFriend == None || Alias_FeralGhoul_Spawn.GetCount() == 0 || Alias_RKR_Ranger.GetCount() == 0
        Return
    EndIf
    Actor ghoul = Alias_FeralGhoul_Spawn.GetAt(0) as Actor
    Actor ranger = Alias_RKR_Ranger.GetAt(0) as Actor
    If ghoul == None || ranger == None || ghoul.IsDead() || ranger.IsDead()
        Return
    EndIf
    ghoul.RemoveFromFaction(REAssaultFactionFriend)
    ranger.RemoveFromFaction(REAssaultFactionFriend)
    ghoul.StartCombat(ranger, True)
    ranger.StartCombat(ghoul, True)
EndFunction

Function Fragment_Stage_1000_Item_00()
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
