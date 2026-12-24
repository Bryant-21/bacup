Function Fragment_Stage_0100_Item_00()
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef != None && WS02status != None
        playerRef.SetValue(WS02status, 1.0)
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    MarkCollected(WS02Holotape01)
EndFunction

Function Fragment_Stage_0300_Item_00()
    MarkCollected(WS02Holotape02)
EndFunction

Function Fragment_Stage_0400_Item_00()
    MarkCollected(WS02Holotape03)
EndFunction

Function Fragment_Stage_0500_Item_00()
    MarkCollected(WS02Holotape04)
EndFunction

Function Fragment_Stage_0600_Item_00()
    MarkCollected(WS02Holotape05)
EndFunction

Function Fragment_Stage_0700_Item_00()
    MarkCollected(WS02Holotape06)
EndFunction

Function Fragment_Stage_0800_Item_00()
    MarkCollected(WS02Holotape07)
EndFunction

Function MarkCollected(ActorValue collectedValue)
    Actor playerRef = Alias_Player.GetActorReference()
    ; RecordHeldTape sets the value before calling this stage. Do not restart its scan.
    If playerRef == None || collectedValue == None || playerRef.GetValue(collectedValue) >= 1.0
        Return
    EndIf
    playerRef.SetValue(collectedValue, 1.0)
    ; Saves whose OnQuestInit ran before the counter registered its inventory events only recover here.
    WS02script controller = (Self as Quest) as WS02script
    If controller != None
        controller.InitializeCollectionTracking()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef != None && WS02status != None
        playerRef.SetValue(WS02status, 2.0)
    EndIf
    SetObjectiveCompleted(100, True)
    CompleteQuest()
    Stop()
EndFunction
