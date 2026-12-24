Function Fragment_Stage_0100_Item_00()
    RegisterForRemoteEvent(Game.GetPlayer(), "OnPlayerLoadGame")
    ResumeHouseOfScares()
EndFunction

Event Actor.OnPlayerLoadGame(Actor akSender)
    ResumeHouseOfScares()
EndEvent

Function ResumeHouseOfScares()
    DefaultQuestlineRestartScript restart = (Self as Quest) as DefaultQuestlineRestartScript
    If restart == None || restart.QuestlineStartedValue == None || restart.Questline == None || restart.Questline.Length == 0
        Return
    EndIf
    Actor player = Game.GetPlayer()
    If player == None || player.GetValue(restart.QuestlineStartedValue) != 1.0
        Return
    EndIf
    ; This checkpoint binds a location and keyword but omits TargetQuest.
    Quest target = Game.GetFormFromFile(0x004F82B8, "SeventySix.esm") as Quest
    DefaultQuestlineRestartScript:QuestRestartData checkpoint = restart.Questline[0]
    If target != None && target.IsStopped() && !target.IsCompleted() && checkpoint != None && checkpoint.KeywordToRestart != None
        checkpoint.KeywordToRestart.SendStoryEventAndWait(checkpoint.LocToSend, player, player)
    EndIf
EndFunction
