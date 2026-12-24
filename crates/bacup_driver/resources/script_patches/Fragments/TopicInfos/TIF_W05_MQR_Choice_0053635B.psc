Function Fragment_End(ObjectReference akSpeakerRef)
    Actor playerRef = Game.GetPlayer()
    If Alias_currentPlayer != None && playerRef != None
        Alias_currentPlayer.ForceRefTo(playerRef)
    EndIf
EndFunction
