Event OnQuestInit()
    If ModValue
        Game.GetPlayer().ModValue(ActorValueToSet, value)
    Else
        Game.GetPlayer().SetValue(ActorValueToSet, value)
    EndIf
EndEvent
