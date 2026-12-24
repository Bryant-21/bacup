Event OnDeath(Actor akKiller)
    If akKiller == None || PlayerAlias == None
        Return
    EndIf

    Quest kQuest = GetOwningQuest()
    If kQuest == None || !kQuest.IsRunning() || kQuest.IsStageDone(100) || akKiller != Game.GetPlayer()
        Return
    EndIf
    If PlayerAlias.GetReference() == None
        PlayerAlias.ForceRefTo(akKiller)
    EndIf
    If PlayerAlias.GetActorReference() == akKiller
        kQuest.SetStage(100)
    EndIf
EndEvent
