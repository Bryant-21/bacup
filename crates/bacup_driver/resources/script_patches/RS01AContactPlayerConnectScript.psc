Event OnQuestInit()
    RegisterForRemoteEvent(Game.GetPlayer(), "OnPlayerLoadGame")
    ResumeFirstContact()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    ResumeFirstContact()
EndEvent

Function ResumeFirstContact()
    Actor player = Game.GetPlayer()
    Quest target = Game.GetFormFromFile(0x003C4C22, "SeventySix.esm") as Quest
    ; Saves in which First Contact missed the start of the training quest wait at 1000 for good.
    If target != None && target.IsRunning() && target.IsStageDone(1000) && !target.IsStageDone(9000)
        Quest training = Game.GetFormFromFile(0x003B32DC, "SeventySix.esm") as Quest
        If training != None && (training.IsRunning() || training.IsCompleted())
            target.SetStage(9000)
        EndIf
        Return
    EndIf
    If player == None || target == None || !target.IsStopped() || target.IsCompleted() || RS01A_Contact_Keyword == None
        Return
    EndIf
    ActorValue started = Game.GetFormFromFile(0x003C4C2D, "SeventySix.esm") as ActorValue
    ActorValue eligible = Game.GetFormFromFile(0x0050204B, "SeventySix.esm") as ActorValue
    If started != None && eligible != None && player.GetValue(started) == 1.0 && player.GetValue(eligible) == 1.0
        RS01A_Contact_Keyword.SendStoryEventAndWait(None, player, player)
    EndIf
EndFunction
