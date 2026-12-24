Function Fragment_Stage_0100_Item_00()
    ObjectReference doorRef = Alias_MainDoor.GetReference()
    If doorRef != None
        doorRef.Unlock()
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    StartDoormanConflict()
EndFunction

Function Fragment_Stage_0300_Item_00()
    StartDoormanConflict()
EndFunction

Function StartDoormanConflict()
    Actor player = Alias_Player.GetActorReference()
    Actor doorman = Alias_Doorman.GetActorReference()
    If !player || !doorman || doorman.IsDead() || IsStageDone(9000)
        Return
    EndIf
    Alias_HostilePlayer.ForceRefIfEmpty(player)
    doorman.StartCombat(player)
EndFunction

Function Fragment_Stage_9000_Item_00()
    Alias_HostilePlayer.Clear()
    Stop()
EndFunction
