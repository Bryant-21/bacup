Event OnHolotapePlay(ObjectReference akTerminalRef)
    TryAdvanceHolotape()
EndEvent

Function TryAdvanceHolotape()
    Actor playerRef = Game.GetPlayer()
    If playerRef != None && playerRef.GetItemCount(HolotapeToWatchFor) > 0
        TryToSetStage(PlayerCheckOverride = True, RefToCheck = playerRef, FormToCheck = HolotapeToWatchFor)
    EndIf
EndFunction

Event OnItemEquipped(Form akBaseObject, ObjectReference akReference)
    ; FO4 sends OnHolotapePlay to the holotape reference, never to the player alias: playing one from the Pip-Boy equips it.
    If akBaseObject == HolotapeToWatchFor
        OnHolotapePlay(None)
    EndIf
EndEvent
