Function Fragment_Begin(ObjectReference akSpeakerRef)
    If DayTripper && PlayersCompleted && PlayersCompleted.Find(Game.GetPlayer()) < 0
        Game.GetPlayer().AddItem(DayTripper, 1)
    EndIf
EndFunction

Function Fragment_End(ObjectReference akSpeakerRef)
    If DayTripper && PlayersCompleted && PlayersCompleted.Find(Game.GetPlayer()) < 0
        PlayersCompleted.AddRef(Game.GetPlayer())
    EndIf
EndFunction
