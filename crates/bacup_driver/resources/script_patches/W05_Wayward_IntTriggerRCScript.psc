Event OnTriggerEnter(ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer()
        Return
    EndIf
    If OwningPlayer == None || OwningPlayer.GetActorReference() != akActionRef
        Return
    EndIf
    If akActionRef.GetValue(W05_Wayward_PlayerCompletedQuestline) < 1.0
        Return
    EndIf
    W05_Wayward_Interior_RandomConvoHandlerStartKeyword.SendStoryEvent(akActionRef.GetCurrentLocation(), akActionRef, akActionRef)
EndEvent
