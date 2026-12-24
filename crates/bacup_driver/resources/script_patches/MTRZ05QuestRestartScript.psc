Event OnQuestInit()
    RegisterForRemoteEvent(Game.GetPlayer(), "OnPlayerLoadGame")
    ResumeLuckyStrike()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    ResumeLuckyStrike()
EndEvent

Function ResumeLuckyStrike()
    Actor player = PlayerAlias.GetActorReference()
    Quest target = Game.GetFormFromFile(0x00019487, "SeventySix.esm") as Quest
    If player == None || player != Game.GetPlayer() || target == None || !target.IsStopped() || target.IsCompleted() || RestartList == None || MTRZ05MapKeyword == None
        Return
    EndIf
    ; Match TierFromPlayerMapValue if multiple saved map values survived an interruption.
    Int index = RestartList.Length - 1
    While index >= 0
        restartData checkpoint = RestartList[index]
        If checkpoint != None && checkpoint.restartActorValue != None && player.GetValue(checkpoint.restartActorValue) > 0.0
            MTRZ05MapKeyword.SendStoryEventAndWait(akRef1 = player, aiValue1 = checkpoint.rewardValue)
            Return
        EndIf
        index -= 1
    EndWhile
EndFunction
