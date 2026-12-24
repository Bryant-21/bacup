Event OnAliasInit()
    ObjectReference marker = SpawnMarker.GetReference()
    Actor player = Game.GetPlayer()
    If marker == None || player == None
        Return
    EndIf
    If player.GetDistance(marker) <= DistanceToTrigger
        GetOwningQuest().SetStage(StageToSet)
    Else
        RegisterForDistanceLessThanEvent(player, marker, DistanceToTrigger)
    EndIf
EndEvent

Event OnDistanceLessThan(ObjectReference akObj1, ObjectReference akObj2, Float afDistance)
    Quest owner = GetOwningQuest()
    If owner && owner.IsRunning() && !owner.IsCompleted() && !owner.IsStageDone(9990) && !owner.IsStageDone(StageToSet)
        owner.SetStage(StageToSet)
    EndIf
EndEvent

Event OnAliasShutdown()
    UnregisterForAllEvents()
EndEvent
