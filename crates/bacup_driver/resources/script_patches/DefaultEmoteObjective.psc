Event OnQuestInit()
    Int index = 0
    While EmotePropertiesArray != None && index < EmotePropertiesArray.Length
        If EmotePropertiesArray[index] != None
            EmotePropertiesArray[index].iEmoteAmount = 0
            SetQuestVariable(EmotePropertiesArray[index].TextReplacementString, 0)
        EndIf
        index += 1
    EndWhile
    index = 0
    While SceneTriggersArray != None && index < SceneTriggersArray.Length
        If SceneTriggersArray[index] != None
            SceneTriggersArray[index].bDoneOnce = False
        EndIf
        index += 1
    EndWhile
    RegisterForRemoteEvent(Game.GetPlayer(), "OnPlayerLoadGame")
    RefreshStageWindows()
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    RefreshStageWindows()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    If akSender == Game.GetPlayer()
        RefreshStageWindows()
    EndIf
EndEvent

Event OnQuestShutdown()
    B21:B21_TFA_PublicEventController bus = EmoteBus()
    If bus != None
        UnregisterForCustomEvent(bus, "B21EmoteV1")
    EndIf
    UnregisterForRemoteEvent(Game.GetPlayer(), "OnPlayerLoadGame")
EndEvent

B21:B21_TFA_PublicEventController Function EmoteBus()
    Return Game.GetFormFromFile(0xFFF017, "B21_TalesFromAppalachia.esm") as B21:B21_TFA_PublicEventController
EndFunction

Bool Function StageWindowOpen(Int aiStageIndex)
    If !IsRunning() || StagesProperties == None || aiStageIndex < 0 || aiStageIndex >= StagesProperties.Length
        Return False
    EndIf
    StagesStruct stage = StagesProperties[aiStageIndex]
    If stage == None
        Return False
    EndIf
    If stage.iPreReqStage > 0 && !IsStageDone(stage.iPreReqStage)
        Return False
    EndIf
    If stage.iEndStage > 0 && IsStageDone(stage.iEndStage)
        Return False
    EndIf
    Return stage.iStageToSet < 0 || !IsStageDone(stage.iStageToSet)
EndFunction

Function RefreshStageWindows()
    currentStageIndexes = new Int[0]
    CurrentEmotePropertiesArray = new EmoteAndAmount[0]
    Int index = 0
    While StagesProperties != None && index < StagesProperties.Length
        If StageWindowOpen(index)
            currentStageIndexes.Add(index)
        EndIf
        index += 1
    EndWhile
    index = 0
    While EmotePropertiesArray != None && index < EmotePropertiesArray.Length
        EmoteAndAmount entry = EmotePropertiesArray[index]
        If entry != None && currentStageIndexes.Find(entry.iStagesIndex) >= 0
            CurrentEmotePropertiesArray.Add(entry)
            UpdateCount(entry)
        EndIf
        index += 1
    EndWhile
    B21:B21_TFA_PublicEventController bus = EmoteBus()
    If bus != None
        If CurrentEmotePropertiesArray.Length > 0
            RegisterForCustomEvent(bus, "B21EmoteV1")
        Else
            UnregisterForCustomEvent(bus, "B21EmoteV1")
        EndIf
    EndIf
EndFunction

Event B21:B21_TFA_PublicEventController.B21EmoteV1(B21:B21_TFA_PublicEventController akSender, Var[] akArgs)
    If akSender == None || akSender != EmoteBus() || akArgs == None || akArgs.Length != 5
        Return
    EndIf
    Int version = akArgs[0] as Int
    Actor playerRef = akArgs[1] as Actor
    String plugin = akArgs[2] as String
    Int sourceID = akArgs[3] as Int
    Int categoryID = akArgs[4] as Int
    If version != 1 || playerRef == None || playerRef != Game.GetPlayer() || plugin != "SeventySix.esm" || sourceID <= 0 || sourceID > 16777215 || categoryID <= 0 || categoryID > 16777215
        Return
    EndIf
    If PlayersRefCollection != None
        If PlayersRefCollection.Find(playerRef) < 0
            Return
        EndIf
    ElseIf PlayerAlias == None || PlayerAlias.GetActorReference() != playerRef
        Return
    EndIf
    Int index = 0
    While EmotePropertiesArray != None && index < EmotePropertiesArray.Length
        EmoteAndAmount entry = EmotePropertiesArray[index]
        If entry != None && StageWindowOpen(entry.iStagesIndex) && MatchesEmote(entry, playerRef, sourceID)
            entry.iEmoteAmount += 1
            UpdateCount(entry)
            CheckSceneTriggers(entry, sourceID)
            CheckStageComplete(entry.iStagesIndex)
        EndIf
        index += 1
    EndWhile
EndEvent

Bool Function MatchesEmote(EmoteAndAmount akEntry, Actor akPlayer, Int aiSourceID)
    If akEntry.EmoteRequired != None && EmoteSourceID(akEntry.EmoteRequired) != aiSourceID
        Return False
    EndIf
    If akEntry.fDistanceToRef >= 0.0
        If akEntry.AliasForDistanceCheck == None
            Return False
        EndIf
        ObjectReference anchor = akEntry.AliasForDistanceCheck.GetReference()
        If anchor == None || akPlayer.GetDistance(anchor) > akEntry.fDistanceToRef
            Return False
        EndIf
    EndIf
    Return True
EndFunction

Int Function EmoteSourceID(Emote akEmote)
    Int localID = akEmote.GetFormID() % 16777216
    ; Papyrus FormIDs above 0x7FFFFFFF are signed, including the remainder.
    If localID < 0
        localID += 16777216
    EndIf
    Return localID
EndFunction

Function UpdateCount(EmoteAndAmount akEntry)
    Int shown = akEntry.iEmoteAmount
    StagesStruct stage = StagesProperties[akEntry.iStagesIndex]
    If shown > akEntry.iEmoteAmountToMake && !stage.bAllowUIOverflow
        shown = akEntry.iEmoteAmountToMake
    EndIf
    SetQuestVariable(akEntry.TextReplacementString, shown)
EndFunction

Function CheckStageComplete(Int aiStageIndex)
    If !StageWindowOpen(aiStageIndex)
        Return
    EndIf
    StagesStruct stage = StagesProperties[aiStageIndex]
    If stage.iStageToSet < 0
        Return
    EndIf
    Bool anyEntry = False
    Int index = 0
    While EmotePropertiesArray != None && index < EmotePropertiesArray.Length
        EmoteAndAmount entry = EmotePropertiesArray[index]
        If entry != None && entry.iStagesIndex == aiStageIndex
            anyEntry = True
            If entry.iEmoteAmount < entry.iEmoteAmountToMake
                Return
            EndIf
        EndIf
        index += 1
    EndWhile
    If anyEntry
        SetStage(stage.iStageToSet)
    EndIf
EndFunction

Function CheckSceneTriggers(EmoteAndAmount akChanged, Int aiSourceID)
    Int index = 0
    While SceneTriggersArray != None && index < SceneTriggersArray.Length
        SceneTriggerStruct trigger = SceneTriggersArray[index]
        If trigger != None && trigger.SceneToTrigger != None && !(trigger.bDoOnce && trigger.bDoneOnce)
            Bool related = False
            If trigger.TextReplacementStringRelatedTo != ""
                related = trigger.TextReplacementStringRelatedTo == akChanged.TextReplacementString
            Else
                related = trigger.EmoteRelatedTo != None && EmoteSourceID(trigger.EmoteRelatedTo) == aiSourceID
            EndIf
            If related && CompareCount(akChanged.iEmoteAmount, trigger.comparingOperator, trigger.iCountToTriggerAt)
                trigger.bDoneOnce = True
                trigger.SceneToTrigger.Start()
            EndIf
        EndIf
        index += 1
    EndWhile
EndFunction

Bool Function CompareCount(Int aiValue, String asOperator, Int aiTarget)
    If asOperator == ">"
        Return aiValue > aiTarget
    ElseIf asOperator == "<"
        Return aiValue < aiTarget
    ElseIf asOperator == "<=" || asOperator == "=<"
        Return aiValue <= aiTarget
    ElseIf asOperator == "==" || asOperator == "="
        Return aiValue == aiTarget
    ElseIf asOperator == "!="
        Return aiValue != aiTarget
    EndIf
    Return aiValue >= aiTarget
EndFunction

Function SetQuestVariable(String asName, Int aiValue)
    If asName == ""
        Return
    EndIf
    Quest owner = Self as Quest
    B21:QuestVariables variables = owner as B21:QuestVariables
    If variables != None
        variables.SetVariable(asName, aiValue as Float)
    EndIf
EndFunction
