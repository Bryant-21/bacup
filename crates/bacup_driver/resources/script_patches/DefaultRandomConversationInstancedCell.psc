Event OnQuestInit()
    Actor playerRef = myPlayer.GetActorReference()
    If playerRef != None
        RegisterForRemoteEvent(playerRef, "OnLocationChange")
        TryRandomConversation(playerRef)
    EndIf
EndEvent

Event Actor.OnLocationChange(Actor akSender, Location akOldLoc, Location akNewLoc)
    If akSender == myPlayer.GetActorReference()
        CancelTimer(1)
        TryRandomConversation(akSender)
    EndIf
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID == 1
        TryRandomConversation(myPlayer.GetActorReference())
    EndIf
EndEvent

Function TryRandomConversation(Actor playerRef)
    If !IsRunning() || playerRef == None || TargetCell == None || playerRef.GetParentCell() != TargetCell
        Return
    EndIf
    If myStoryManagerKeyword != None
        myStoryManagerKeyword.SendStoryEvent(playerRef.GetCurrentLocation(), playerRef, playerRef)
        StartTimer(TimerBetweenConvos as Float, 1)
    EndIf
EndFunction

Event OnQuestShutdown()
    CancelTimer(1)
    Actor playerRef = myPlayer.GetActorReference()
    If playerRef != None
        UnregisterForRemoteEvent(playerRef, "OnLocationChange")
    EndIf
EndEvent
