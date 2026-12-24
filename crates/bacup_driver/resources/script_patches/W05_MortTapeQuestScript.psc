Event OnQuestInit()
    Actor player = Game.GetPlayer()
    If player != None && TargetTape != None
        ; The controller starts this quest from the pickup. Playback equips the tape on the player.
        RegisterForRemoteEvent(player, "OnItemEquipped")
    EndIf
EndEvent

Event Actor.OnItemEquipped(Actor akSender, Form akBaseObject, ObjectReference akReference)
    If akSender == Game.GetPlayer() && akBaseObject == TargetTape
        ProcessHolotape(TargetTape)
    EndIf
EndEvent

Event OnQuestShutdown()
    UnregisterForAllEvents()
    CancelTimer(CooldownTimerID)
    Int index = 0
    While index < TutorialData.Length
        CancelTimer(index + 1)
        TutorialData[index].bTimerProcessed = False
        index += 1
    EndWhile
EndEvent

Function ProcessHolotape(Holotape playedTape)
    If playedTape == None || playedTape != TargetTape
        Return
    EndIf

    Float lastDelay = 0.0
    Int index = 0
    While index < TutorialData.Length
        TutorialDatum entry = TutorialData[index]
        If entry.TargetMessage != None && !entry.bTimerProcessed
            entry.bTimerProcessed = True
            StartTimer(entry.DisplayDelay, index + 1)
            If entry.DisplayDelay > lastDelay
                lastDelay = entry.DisplayDelay
            EndIf
        EndIf
        index += 1
    EndWhile
    If lastDelay > 0.0
        StartTimer(lastDelay + W05_Wayward_MortTapeTutorialCooldown.GetValue(), CooldownTimerID)
    EndIf
EndFunction

Event OnTimer(Int aiTimerID)
    If aiTimerID != CooldownTimerID
        If IsRunning()
            ShowTutorialEntry(aiTimerID - 1)
        EndIf
        Return
    EndIf

    Int index = 0
    While index < TutorialData.Length
        TutorialData[index].bTimerProcessed = False
        index += 1
    EndWhile
EndEvent

Function ShowTutorialEntry(Int aiIndex)
    If aiIndex < 0 || aiIndex >= TutorialData.Length
        Return
    EndIf
    If TutorialData[aiIndex].TargetMessage != None
        TutorialData[aiIndex].TargetMessage.Show()
    EndIf
EndFunction
