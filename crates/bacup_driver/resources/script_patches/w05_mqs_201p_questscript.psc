; FO4's lab trigger cannot run stage 125 again after it sends the player to The Motherlode.
Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == 150 && MTR05_Mother && !IsStageDone(175)
        RegisterForRemoteEvent(MTR05_Mother, "OnStageSet")
        RegisterForRemoteEvent(Game.GetPlayer(), "OnPlayerLoadGame")
        TryMotherlodeHandoff()
    ElseIf auiStageID == 175
        StopWatchingMotherlode()
    EndIf
EndEvent

Event Quest.OnStageSet(Quest akSender, Int auiStageID, Int auiItemID)
    If akSender == MTR05_Mother && auiStageID == 500
        TryMotherlodeHandoff()
    EndIf
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    TryMotherlodeHandoff()
EndEvent

Function TryMotherlodeHandoff()
    If IsRunning() && IsStageDone(150) && !IsStageDone(175) && !IsStageDone(200) && MTR05_Mother && MTR05_Mother.IsStageDone(500)
        SetStage(175)
    EndIf
EndFunction

Function StopWatchingMotherlode()
    If MTR05_Mother
        UnregisterForRemoteEvent(MTR05_Mother, "OnStageSet")
    EndIf
    UnregisterForRemoteEvent(Game.GetPlayer(), "OnPlayerLoadGame")
EndFunction

Event OnQuestShutdown()
    StopWatchingMotherlode()
EndEvent
