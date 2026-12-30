Function Fragment_Begin(ObjectReference akSpeakerRef)
    If ToyAlien != None
        Game.GetPlayer().RemoveItem(ToyAlien, 1, true, akSpeakerRef)
    EndIf
    If ToyForPlayer != None
        Game.GetPlayer().AddItem(ToyForPlayer, 1)
    EndIf
    If PlayerAlias != None
        PlayerAlias.ForceRefTo(Game.GetPlayer())
    EndIf
EndFunction
