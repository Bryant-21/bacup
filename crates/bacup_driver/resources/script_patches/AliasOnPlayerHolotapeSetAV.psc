Event OnHolotapePlay(ObjectReference akTerminalRef)
    If setAVonEnd
        Return
    EndIf
    Actor playerRef = Game.GetPlayer()
    If playerRef && HolotapeAV && HolotapeToWatchFor && playerRef.GetItemCount(HolotapeToWatchFor) > 0
        If playerRef.GetValue(HolotapeAV) != Value
            playerRef.SetValue(HolotapeAV, Value as Float)
        EndIf
    EndIf
EndEvent

Event OnItemEquipped(Form akBaseObject, ObjectReference akReference)
    ; FO4 sends OnHolotapePlay to the holotape reference, never to the player alias: playing one from the Pip-Boy equips it.
    If akBaseObject == HolotapeToWatchFor
        OnHolotapePlay(None)
    EndIf
EndEvent
