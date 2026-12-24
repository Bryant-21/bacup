Function Fragment_Begin(ObjectReference akSpeakerRef)
    If Alias_PlayerHelper != None
        Alias_PlayerHelper.ForceRefTo(Game.GetPlayer())
    EndIf
EndFunction
